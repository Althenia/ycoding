use super::*;
use crate::{
    atelier::{Attempt, Pin, View, attempt_key},
    presentation::ShellPalette,
};
use gpui::{FontWeight, Stateful};

pub(super) mod detail;

#[derive(Clone)]
pub(super) enum Action {
    Inspect(String),
    Pick(String),
    ComparePicks,
    ClearPicks,
    Compare(Option<String>),
    Choose,
    CancelChoose,
    Revisit,
    Timeline,
    Code(Option<String>),
    Attach(Vec<Pin>),
    Remove(String),
    Display(detail::Change),
    Expand,
    Close,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Saved {
    pub selected: String,
    pub compare: Option<String>,
    pub return_to: Option<(View, String)>,
}

#[derive(Default)]
pub(super) struct Workbench {
    pub selected: Option<String>,
    pub picks: Vec<String>,
    pub compare: Option<String>,
    pub expanded: bool,
    parked: [bool; 3],
    shown: View,
    pub reveal: bool,
    pub following: Option<String>,
    pub last: Option<Saved>,
    pub followed: Option<Saved>,
    pub display: detail::Display,
    pub path: Option<String>,
    pub choosing: bool,
    pub scroll: ScrollHandle,
    opener: Option<FocusHandle>,
}

impl Workbench {
    pub fn close(&mut self) {
        *self = Self {
            picks: std::mem::take(&mut self.picks),
            last: self.last.take(),
            followed: self.followed.take(),
            following: self.following.take(),
            shown: self.shown,
            ..Default::default()
        };
    }

    fn slot(view: View) -> usize {
        View::ALL
            .iter()
            .position(|candidate| *candidate == view)
            .unwrap_or_default()
    }

    pub(super) fn show(&mut self, view: View) {
        self.parked[Self::slot(self.shown)] = self.expanded;
        self.expanded = self.parked[Self::slot(view)];
        self.shown = view;
    }

    pub(super) fn snapshot(&self, return_to: Option<(View, String)>) -> Option<Saved> {
        self.selected
            .clone()
            .map(|selected| Saved {
                selected,
                compare: self.compare.clone(),
                return_to,
            })
            .or_else(|| self.last.clone())
    }

    fn top(&mut self) {
        self.scroll.set_offset(gpui::point(px(0.), px(0.)));
        self.choosing = false;
        self.path = None;
        self.display = Default::default();
    }
}

fn files<'a>(state: &'a State, message: &str) -> Vec<&'a crate::captured_origin::File> {
    crate::captured_origin::current(state)
        .into_iter()
        .flat_map(|origin| &origin.groups)
        .filter(|group| group.message == message)
        .flat_map(|group| &group.files)
        .collect()
}

fn label(value: impl Into<gpui::SharedString>, color: u32) -> Div {
    shell::mono()
        .text_size(gpui::rems(0.75))
        .line_height(gpui::rems(1.125))
        .text_color(rgb(color))
        .child(value.into())
}

fn status(value: &str, palette: ShellPalette) -> Div {
    let (word, ink, mark) = match value {
        "failed" | "error" => ("Failed", palette.danger_ink, palette.danger_graphic),
        "completed" => ("Done", palette.success_ink, palette.success_graphic),
        "running" => ("Running", palette.current_ink, palette.accent_graphic),
        "pending" => ("Pending", palette.warning_ink, palette.warning_graphic),
        _ => (value, palette.secondary_ink, palette.subtle),
    };
    shell::state_mark(view::safe_text(word), ink, mark)
}

const PANEL_BASE_HEADER: f32 = 48.;
const SINGLE_PANEL_HEIGHT: f32 = 340.;

impl Desktop {
    pub(super) fn sync_evidence_tab(&mut self) {
        if self.evidence.selected.is_none() {
            self.atelier_return = None;
        }
        self.evidence.show(self.atelier_view);
        self.evidence.reveal = self.atelier_view == View::Timeline;
        if self.atelier_view == View::Focus {
            self.focus_jump.clone_from(&self.evidence.selected);
        }
    }

    pub(super) fn evidence_action(
        &mut self,
        action: Action,
        window: &mut Window,
        cx: &mut Context<Root>,
    ) {
        match action {
            Action::Inspect(key) => {
                let Some(messages) =
                    view::displayable(&self.state.chat.transcript, &self.state.connection)
                else {
                    return;
                };
                if Attempt::find(messages, &key).is_none() {
                    self.notice = Some("This attempt is no longer available. Load the original history to inspect it.".into());
                    return;
                }
                let same_view = self.atelier_view == View::Focus;
                if !same_view {
                    self.atelier_return = Some((self.atelier_view, key.clone()));
                }
                let opener = same_view.then(|| window.focused(cx)).flatten();
                self.evidence.close();
                self.evidence.opener = opener;
                self.evidence.selected = Some(key.clone());
                self.focus_jump = Some(key);
                self.set_atelier_view(View::Focus);
                window.focus(&self.evidence_focus, cx);
            }
            Action::Pick(key) => {
                if let Some(index) = self.evidence.picks.iter().position(|item| item == &key) {
                    self.evidence.picks.remove(index);
                } else if self.evidence.picks.len() < 2 {
                    self.evidence.picks.push(key);
                } else {
                    self.notice = Some("Deselect one attempt before choosing another pair.".into());
                }
            }
            Action::ClearPicks => self.evidence.picks.clear(),
            Action::ComparePicks => {
                let [other, key] = self.evidence.picks.as_slice() else {
                    return;
                };
                let (other, key) = (other.clone(), key.clone());
                self.evidence_action(Action::Inspect(key.clone()), window, cx);
                if self.evidence.selected.as_ref() == Some(&key) {
                    self.evidence.compare = Some(other);
                }
            }
            Action::Compare(key) => {
                self.evidence.top();
                self.evidence.compare = key;
                window.focus(&self.evidence_focus, cx);
            }
            Action::Choose => {
                self.evidence.top();
                self.evidence.choosing = true;
            }
            Action::CancelChoose => {
                self.evidence.choosing = false;
                window.focus(&self.evidence_focus, cx);
            }
            Action::Revisit => {
                let Some(saved) = self.evidence.followed.clone() else {
                    return;
                };
                let Some(messages) =
                    view::displayable(&self.state.chat.transcript, &self.state.connection)
                else {
                    return;
                };
                if Attempt::find(messages, &saved.selected).is_none() {
                    self.notice = Some("This attempt is no longer available. Load the original history to inspect it.".into());
                    return;
                }
                self.reading.menu = false;
                let opener = window.focused(cx);
                self.evidence.close();
                self.evidence.opener = opener;
                self.evidence.selected = Some(saved.selected.clone());
                self.evidence.compare = saved.compare;
                self.atelier_return = saved.return_to;
                self.focus_jump = Some(saved.selected);
                window.focus(&self.evidence_focus, cx);
            }
            Action::Timeline => {
                self.set_atelier_view(View::Timeline);
                self.evidence.expanded = false;
                self.evidence.top();
                self.evidence.reveal = true;
                window.focus(&self.evidence_focus, cx);
            }
            Action::Code(path) => {
                self.evidence.top();
                self.evidence.path = path;
            }
            Action::Display(change) => self.evidence.display.apply(change),
            Action::Attach(pins) => {
                if pins.is_empty() || pins.iter().any(|pin| pin.resolve(&self.state).is_none()) {
                    self.notice = Some(
                        "This evidence changed. Review the current attempt before attaching it."
                            .into(),
                    );
                    return;
                }
                let mut next = self.draft.evidence.clone();
                for pin in pins {
                    next.retain(|old| {
                        old.reference.message_id != pin.reference.message_id || old.part != pin.part
                    });
                    next.push(pin);
                }
                if next.len() > 2 {
                    self.notice = Some("Remove an attached attempt before adding another.".into());
                    return;
                }
                if let Some(selected) = self.evidence.selected.clone() {
                    self.evidence.last = Some(Saved {
                        selected,
                        compare: self.evidence.compare.clone(),
                        return_to: self.atelier_return.clone(),
                    });
                }
                self.draft.evidence = next;
                self.evidence.close();
                window.focus(&self.composer.focus_handle(cx), cx);
            }
            Action::Remove(key) => {
                self.draft
                    .evidence
                    .retain(|pin| attempt_key(&pin.reference.message_id, &pin.part) != key);
                window.focus(&self.composer.focus_handle(cx), cx);
            }
            Action::Expand => {
                self.evidence.expanded = !self.evidence.expanded;
                window.focus(&self.evidence_focus, cx);
            }
            Action::Close => {
                let opener = self.evidence.opener.take();
                self.evidence.close();
                window.focus(opener.as_ref().unwrap_or_else(|| self.atelier_tab()), cx);
            }
        }
    }

    fn evidence_button(
        &self,
        id: impl Into<String>,
        text: impl Into<String>,
        action: Action,
        palette: ShellPalette,
    ) -> Stateful<Div> {
        shell::text_action(
            self.button(id, text, None, super::Action::Evidence(action)),
            palette,
        )
        .flex_none()
    }

    pub(super) fn evidence_tray(&self, palette: ShellPalette) -> Div {
        div()
            .scene_probe("evidence-tray")
            .w_full()
            .flex()
            .items_center()
            .gap_2()
            .children(self.draft.evidence.iter().map(|pin| {
                let current = pin.resolve(&self.state).is_some();
                let key = attempt_key(&pin.reference.message_id, &pin.part);
                let title = view::safe_text(
                    pin.reference
                        .label
                        .rsplit_once(" · ")
                        .map_or(pin.reference.label.as_str(), |(title, _)| title),
                );
                div()
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .items_center()
                    .gap_1()
                    .px_2()
                    .rounded(px(8.))
                    .bg(rgb(palette.sheet))
                    .shadow(shell::paper_shadow(palette))
                    .child(status(if current { &pin.status } else { "Stale" }, palette))
                    .child(
                        self.evidence_button(
                            format!("revisit-{}", pin.part),
                            title.clone(),
                            Action::Inspect(key.clone()),
                            palette,
                        )
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .aria_label(format!("Inspect attached {title}")),
                    )
                    .child(
                        self.evidence_button(
                            format!("remove-{}", pin.part),
                            "Remove",
                            Action::Remove(key),
                            palette,
                        )
                        .aria_label(format!("Remove {} {title} from draft", pin.status)),
                    )
            }))
    }

    fn attempt_output(
        &self,
        attempt: &Attempt<'_>,
        role: &str,
        width: f32,
        palette: ShellPalette,
    ) -> Div {
        let mut item = view::build_tool_item(attempt.part).expect("tool part");
        item.id = attempt.key();
        let component = attempt.component();
        column()
            .flex_1()
            .min_w_0()
            .gap_2()
            .scene_probe(&format!("output-{}", attempt.id))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(label(role.to_owned(), palette.secondary_ink))
                    .child(div().flex_1())
                    .children(
                        item.duration
                            .clone()
                            .map(|duration| label(duration, palette.tertiary_ink)),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(status(attempt.status, palette))
                    .child(
                        div()
                            .scene_probe(&format!("subject-{}", attempt.id))
                            .text_size(gpui::rems(1.))
                            .line_height(gpui::rems(1.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(palette.ink))
                            .child(view::safe_text(&component.title)),
                    )
                    .when(attempt.shell, |row| {
                        row.child(label(
                            view::safe_text(&attempt.title),
                            palette.secondary_ink,
                        ))
                    }),
            )
            .child(self.evidence_output(&item, width, palette))
    }

    pub(super) fn evidence_panel(
        &self,
        state: &State,
        width: f32,
        height: f32,
        header: f32,
        palette: ShellPalette,
    ) -> Option<AnyElement> {
        let key = self.evidence.selected.as_ref()?;
        let messages = view::displayable(&state.chat.transcript, &state.connection)
            .map_or(&[][..], Vec::as_slice);
        let selected = Attempt::find(messages, key);
        let comparison = self
            .evidence
            .compare
            .as_deref()
            .and_then(|key| Attempt::find(messages, key));
        let expanded = self.evidence.expanded;
        let width = (width - 48.).min(if expanded { 1440. } else { 1024. });
        let split = width >= 768.;
        let timeline_split = self.atelier_view == View::Timeline && comparison.is_some() && split;
        let header_growth = header - PANEL_BASE_HEADER;
        let mut header = div()
            .flex()
            .flex_wrap()
            .flex_none()
            .gap_1()
            .items_center()
            .child(
                label(
                    if comparison.is_some() {
                        "COMPARE ATTEMPTS"
                    } else {
                        "RECORDED EVIDENCE"
                    },
                    palette.secondary_ink,
                )
                .font_weight(FontWeight::SEMIBOLD)
                .mr_2(),
            );
        let mut body = column()
            .id("evidence-body")
            .scene_probe("evidence-body")
            .min_h_0()
            .flex_1()
            .when(timeline_split && !expanded, |body| body.flex_auto())
            .gap_2()
            .track_scroll(&self.evidence.scroll)
            .overflow_y_scroll()
            .on_scroll(|_, _, cx| cx.stop_propagation());
        if let Some(current) = selected {
            let patches = files(state, &current.message.id);
            let compare = self.evidence.compare.is_some();
            let code = self.evidence.path.is_some();
            let pins = current.pin(state).and_then(|pin| {
                if compare {
                    Some(vec![pin, comparison.as_ref()?.pin(state)?])
                } else {
                    Some(vec![pin])
                }
            });
            if code || self.evidence.choosing {
                header = header.child(self.evidence_button(
                    "evidence-output",
                    "Output",
                    Action::Code(None),
                    palette,
                ));
            }
            if !code && let Some(file) = patches.first() {
                header = header.child(self.evidence_button(
                    "evidence-code",
                    "Linked code",
                    Action::Code(Some(file.path.clone())),
                    palette,
                ));
            }
            if current.shell && self.atelier_view != View::Timeline {
                header = header.child(
                    self.evidence_button(
                        "evidence-timeline",
                        "Timeline",
                        Action::Timeline,
                        palette,
                    )
                    .aria_label("Locate in Timeline"),
                );
            }
            let earlier = || {
                Attempt::all(messages)
                    .take_while(|entry| entry.key() != *key)
                    .filter(|entry| entry.shell == current.shell && entry.status == "completed")
            };
            if compare {
                header = header.child(self.evidence_button(
                    "end-comparison",
                    "Clear comparison",
                    Action::Compare(None),
                    palette,
                ));
            } else if let Some(prior) = current.previous_success(messages, state) {
                header = header.child(self.evidence_button(
                    format!("compare-{}", prior.id),
                    "Compare prior success",
                    Action::Compare(Some(prior.key())),
                    palette,
                ));
            }
            if !self.evidence.choosing && earlier().nth(1).is_some() {
                header = header.child(self.evidence_button(
                    "choose-comparison",
                    "Choose earlier",
                    Action::Choose,
                    palette,
                ));
            }
            if let Some(pins) = pins {
                header = header.child(
                    self.evidence_button(
                        if compare {
                            "attach-both"
                        } else {
                            "attach-attempt"
                        },
                        if compare {
                            "Attach both"
                        } else {
                            "Attach reference"
                        },
                        Action::Attach(pins),
                        palette,
                    )
                    .font_weight(FontWeight::SEMIBOLD),
                );
            } else {
                header = header.child(label(
                    if state.connection.revision().is_none()
                        || state.chat.transcript_refresh_error.is_some()
                    {
                        "Stale · read only"
                    } else {
                        "Read only"
                    },
                    palette.warning_ink,
                ));
            }
            if self.evidence.choosing {
                body = body.children(earlier().enumerate().map(|(index, other)| {
                    self.evidence_button(
                        format!("earlier-{}", other.id),
                        format!(
                            "{}   {}   {}",
                            index + 1,
                            view::safe_text(&other.title),
                            other.summary.as_deref().unwrap_or("Completed")
                        ),
                        Action::Compare(Some(other.key())),
                        palette,
                    )
                }));
            } else if let Some(path) = &self.evidence.path {
                let partial =
                    crate::captured_origin::current(state).is_some_and(|origin| origin.partial);
                body = body.child(
                    div()
                        .flex()
                        .items_center()
                        .flex_wrap()
                        .gap_1()
                        .child(label(
                            if partial {
                                "PARTIAL · SAME MESSAGE"
                            } else {
                                "CAPTURED IN THIS MESSAGE"
                            },
                            palette.secondary_ink,
                        ))
                        .children(patches.iter().enumerate().map(|(index, file)| {
                            shell::text_action(
                                self.button(
                                    format!("evidence-file-{index}"),
                                    view::safe_text(&file.path),
                                    Some(file.path == *path),
                                    super::Action::Evidence(Action::Code(Some(file.path.clone()))),
                                ),
                                palette,
                            )
                            .min_w_0()
                            .max_w_full()
                        })),
                );
                if let Some(file) = patches.iter().find(|file| file.path == *path) {
                    body = body.child(div().scene_probe("evidence-patch").child(
                        self.evidence_patch(
                            path,
                            file.patch.as_deref().unwrap_or_default(),
                            width,
                            palette,
                        ),
                    ));
                } else {
                    body = body.child("This file is not in the current capture.");
                }
            } else if let Some(other) = &comparison {
                let available = if split { width / 2. - 22. } else { width - 24. };
                body = body.child(
                    div()
                        .flex_none()
                        .flex()
                        .gap_3()
                        .when(!split, |d| d.flex_col())
                        .child(
                            self.attempt_output(&current, "SELECTED", available, palette)
                                .when(!split, |d| d.flex_none()),
                        )
                        .child(
                            self.attempt_output(other, "COMPARISON", available, palette)
                                .when(!split, |d| d.flex_none()),
                        ),
                );
            } else {
                if compare {
                    body = body.child(label(
                        "Compared attempt no longer resident",
                        palette.warning_ink,
                    ));
                }
                body = body.child(
                    self.attempt_output(
                        &current,
                        if current.component().kind == "test" {
                            "TEST RUN"
                        } else {
                            "SELECTED"
                        },
                        width - 24.,
                        palette,
                    )
                    .flex_none(),
                );
                if let Some(file) = patches.first() {
                    body = body.child(label(
                        format!(
                            "Captured with this message · {}",
                            view::safe_text(&file.path)
                        ),
                        palette.secondary_ink,
                    ));
                    if let Some(patch) = file.patch.as_deref() {
                        body = body.child(self.evidence_patch(
                            &file.path,
                            patch,
                            width - 24.,
                            palette,
                        ));
                    }
                }
            }
        } else {
            body = body.child(label(
                "Attempt unavailable. Load older history or return to the original sheet.",
                palette.warning_ink,
            ));
        }
        header = header
            .child(div().flex_1())
            .child(
                self.evidence_button(
                    "evidence-expand",
                    if expanded { "Collapse" } else { "Expand" },
                    Action::Expand,
                    palette,
                )
                .track_focus(&self.evidence_focus)
                .aria_expanded(expanded),
            )
            .child(self.icon_button(
                "evidence-close",
                "Close evidence",
                super::icons::Icon::Close,
                palette,
                super::Action::Evidence(Action::Close),
            ));
        let panel_height = if comparison.is_some() && !split {
            336.
        } else if comparison.is_some() {
            264.
        } else {
            SINGLE_PANEL_HEIGHT - header_growth
        };
        let min_height = if comparison.is_some() && split {
            208.
        } else {
            120.
        };
        let [track, panel] = self.atelier_fit.get();
        let fitted = if self.atelier_view == View::Timeline && track > 0. && panel > 0. {
            panel_height
                .min((track + panel - super::atelier::timeline::CONTEXT_TRACK).max(min_height))
        } else {
            panel_height
        };
        Some(
            column()
                .scene_probe("evidence-panel")
                .relative()
                .child({
                    let fit = self.atelier_fit.clone();
                    gpui::canvas(
                        move |bounds, _, _| {
                            let [track, _] = fit.get();
                            fit.set([track, f32::from(bounds.size.height)]);
                        },
                        |_, (), _, _| {},
                    )
                    .absolute()
                    .inset_0()
                })
                .mx_auto()
                .w(px(width))
                .max_w_full()
                .when(expanded, |panel| panel.flex_1().min_h_0())
                .when(!expanded, |panel| {
                    let available = (height - 264.).max(192.);
                    let panel = panel.flex_shrink(1.).min_h(px(min_height));
                    if timeline_split {
                        panel
                            .min_h(px(fitted.min(available).max(min_height)))
                            .max_h(px(panel_height.min(available)))
                    } else {
                        panel.h(px(fitted.min(available)))
                    }
                })
                .rounded(px(8.))
                .bg(rgb(palette.sheet))
                .border_1()
                .border_color(rgb(palette.divider))
                .shadow(shell::paper_shadow(palette))
                .px_3()
                .pb_2()
                .pt_1()
                .gap_2()
                .child(
                    header
                        .border_b_1()
                        .border_color(rgb(palette.divider))
                        .pb_1(),
                )
                .child(body)
                .into_any_element(),
        )
    }
}
