use super::actions::{local_runtime, project_session};
use super::*;
use crate::gpui_host::Action as HostAction;

mod layout;
mod review;

pub(in crate::gpui_host::meeting) struct Home<'a> {
    pub(in crate::gpui_host::meeting) panel: &'a Panel,
    pub(in crate::gpui_host::meeting) state: &'a State,
    pub(in crate::gpui_host::meeting) setup: Div,
    pub(in crate::gpui_host::meeting) joining: bool,
    pub(in crate::gpui_host::meeting) compatible: bool,
    pub(in crate::gpui_host::meeting) actions: Div,
}

fn words(text: impl AsRef<str>, p: ShellPalette) -> Stateful<Div> {
    idle::meeting_words(view::safe_text(text.as_ref()))
        .text_size(gpui::rems(14. / 16.))
        .line_height(gpui::rems(21. / 16.))
        .text_color(rgb(p.ink))
}

fn meta(text: impl AsRef<str>, p: ShellPalette) -> Div {
    shell::mono()
        .min_w_0()
        .whitespace_normal()
        .text_size(gpui::rems(12. / 16.))
        .line_height(gpui::rems(18. / 16.))
        .text_color(rgb(p.secondary_ink))
        .child(idle::meeting_words(view::safe_text(text.as_ref())))
}

fn heading(text: impl AsRef<str>, p: ShellPalette) -> Stateful<Div> {
    gpui_view::says(
        div()
            .min_w_0()
            .whitespace_normal()
            .text_size(gpui::rems(17. / 16.))
            .line_height(gpui::rems(24. / 16.))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(rgb(p.ink)),
        Role::Heading,
        view::safe_text(text.as_ref()),
    )
}

fn warning(text: impl AsRef<str>, p: ShellPalette) -> Stateful<Div> {
    words(text, p)
        .role(Role::Alert)
        .text_color(rgb(p.warning_ink))
}

fn project(review: Option<&Review>, view: &View) -> String {
    let label = review
        .and_then(|r| r.project.as_deref())
        .filter(|s| !s.trim().is_empty())
        .or_else(|| Path::new(&view.directory).file_name()?.to_str())
        .unwrap_or("Project");
    view::safe_text(label)
}

fn can_read(state: &State) -> bool {
    let view = &state.meeting;
    view.current(state.connection.revision())
        && !view.reading
        && view.engineering.pending.is_none()
        && view.engineering.reload.is_none()
}

fn can_write(state: &State, reader: &Reader) -> bool {
    can_read(state)
        && reader.leaving_preview.is_none()
        && state
            .meeting
            .engineering
            .writable(state.connection.revision())
        && reader.sent.is_none()
        && reader.queued.is_none()
}

fn can_refresh(state: &State, reader: &Reader) -> bool {
    let view = &state.meeting;
    view.current(state.connection.revision())
        && !view.reading
        && reader.queued.is_none()
        && reader.leaving_preview.is_none()
        && (view.engineering.reload.is_none() || reader.read_failed)
}

impl Controls<'_> {
    pub(in crate::gpui_host::meeting) fn accent_button(
        &self,
        id: &str,
        text: &str,
        action: Action,
        enabled: bool,
    ) -> Stateful<Div> {
        let p = self.palette;
        let button = if enabled {
            self.action(id, text, action, None)
                .flex()
                .items_center()
                .py_0()
                .border_1()
                .border_color(gpui::transparent_black())
                .text_size(px(presentation::tokens::BODY.size))
                .line_height(px(16.))
                .bg(rgb(p.accent_solid))
                .text_color(rgb(p.on_accent))
                .hover(move |style| style.bg(rgb(p.accent_solid_hover)).shadow(shell::lifted(p)))
                .active(move |style| style.bg(rgb(p.accent_solid)).shadow(Vec::new()))
                .focus_visible(move |style| style.border_color(rgb(p.focus)).shadow(shell::glow(p)))
        } else {
            self.button(id, text, action, false, None)
        };
        button
            .flex_none()
            .px(px(16.))
            .min_h(px(40.))
            .rounded(px(6.))
            .justify_center()
    }

    fn primary_review(
        &self,
        id: &str,
        text: &str,
        event: Event,
        enabled: bool,
        scope: &Arc<Scope>,
    ) -> Stateful<Div> {
        self.accent_button(
            &format!("engineering-{id}"),
            text,
            Action::ScopedEngineering(event, scope.clone()),
            enabled,
        )
    }

    pub(in crate::gpui_host::meeting::engineering) fn review_action(
        &self,
        id: &str,
        text: &str,
        event: Event,
        enabled: bool,
        scope: &Arc<Scope>,
    ) -> Stateful<Div> {
        let action = if matches!(event, Event::Back | Event::DismissPreview | Event::Refresh) {
            Action::Engineering(event)
        } else {
            Action::ScopedEngineering(event, scope.clone())
        };
        self.button(&format!("engineering-{id}"), text, action, enabled, None)
            .flex_none()
    }

    fn option(
        &self,
        id: &str,
        text: &str,
        event: Event,
        selected: bool,
        scope: &Arc<Scope>,
    ) -> Stateful<Div> {
        self.button(
            &format!("engineering-{id}"),
            text,
            Action::ScopedEngineering(event, scope.clone()),
            true,
            Some(selected),
        )
    }
}

fn feedback(reader: &Reader, state: &State, p: ShellPalette) -> Option<AnyElement> {
    let view = &state.meeting;
    let e = &view.engineering;
    if state.connection.revision().is_none() || view.connection != state.connection.revision() {
        return Some(
            warning(
                "Offline · Last known evidence. Reconnect before making changes.",
                p,
            )
            .into_any_element(),
        );
    }
    if let Some(message) = reader
        .notice
        .as_deref()
        .or(e.issue.as_deref())
        .or(view.read_issue.as_deref())
        .or(view.notice.as_deref())
    {
        return Some(warning(message, p).into_any_element());
    }
    let pending = match e.pending.as_deref() {
        Some("analyze") => "Analyzing privately…",
        Some("cancel") => "Requesting cancellation…",
        Some("import") => "Importing recording…",
        Some("passive-start") => "Starting passive recording…",
        Some("passive-stop") => "Stopping and saving recording…",
        Some("frame" | "clip") => "Verifying media…",
        Some("draft") => "Creating work draft…",
        Some("implement") => "Starting implementation…",
        Some("delete") => "Deleting saved meeting…",
        Some(_) => "Saving changes…",
        None if e.reload.is_some() || reader.queued.is_some() => "Refreshing evidence…",
        None if reader.sent.is_some() => "Sending…",
        None if !view.reading && e.revision.is_none() => "Refresh to check the latest evidence.",
        _ => return None,
    };
    Some(
        words(pending, p)
            .role(Role::Status)
            .text_color(rgb(p.secondary_ink))
            .into_any_element(),
    )
}

pub(in crate::gpui_host::meeting) fn history(
    panel: &Panel,
    state: &State,
    search_field: Div,
    controls: &Controls<'_>,
    actions: Div,
) -> AnyElement {
    let reader = &panel.engineering;
    let p = controls.palette;
    let view = &state.meeting;
    let scope = Scope::capture(reader, state);
    let read = can_read(state) && reader.queued.is_none();
    let result = reader.read(&view.engineering);
    let mut list = column()
        .id("meeting-recent-section")
        .scene_probe("meeting-recent-section")
        .role(Role::Group)
        .aria_label("Project meeting history")
        .w_full()
        .flex_none()
        .max_w(px(824.))
        .mx_auto()
        .pt_2()
        .pb_6()
        .gap_3()
        .child(
            row()
                .justify_between()
                .child(heading(format!("{} · Meetings", project(result, view)), p))
                .child(controls.review_action(
                    "refresh",
                    "Refresh",
                    Event::Refresh,
                    can_refresh(state, reader),
                    &scope,
                )),
        )
        .child(
            row()
                .items_end()
                .gap_2()
                .child(div().flex_1().min_w(px(160.)).child(search_field))
                .child(controls.review_action("search", "Search", Event::Search, read, &scope)),
        )
        .child(actions)
        .children(feedback(reader, state, p));
    if !reader.stack.is_empty() {
        list =
            list.child(controls.review_action("back", "Previous page", Event::Back, true, &scope));
    }
    if let Some(page) = result {
        if page.cards.is_empty() {
            list = list.child(words(
                if reader.place.page.search.trim().is_empty() {
                    "No meetings in this project yet. Start a meeting or import a recording."
                } else {
                    "No matches. Try a different search or clear the field."
                },
                p,
            ));
        }
        for (index, card) in page.cards.iter().enumerate() {
            let item = &card.meeting;
            let title = if item.title.trim().is_empty() {
                "Untitled meeting"
            } else {
                &item.title
            };
            let text = format!("{} · {} · {}", card.detail(), item.status, item.stamp());
            let sender = controls.tx.clone();
            let open =
                Action::ScopedEngineering(Event::Open(item.meeting_id.clone()), scope.clone());
            let body = column()
                .w_full()
                .gap_1()
                .child(words(title, p).font_weight(FontWeight::SEMIBOLD))
                .child(meta(&text, p).when(card.unresolved > 0, |line| {
                    line.text_color(rgb(p.current_ink))
                }))
                .when_some(card.issue.as_deref(), |body, issue| {
                    body.child(warning(issue, p))
                });
            let button = gpui_view::action_button_with_body(
                format!("meeting-engineering-history-{index}"),
                body,
                view::safe_text(&format!("Open {title}. {text}")),
                None,
                Rc::new(move || {
                    let _ = sender.try_send(HostAction::Meeting(open.clone()));
                }),
            )
            .flex_1()
            .min_w_0()
            .py_2()
            .hover(move |style| style.bg(rgb(p.hover)));
            let line = row()
                .gap_2()
                .w_full()
                .items_center()
                .border_t_1()
                .border_color(rgb(p.divider))
                .child(button)
                .when(!card.can_stop_passive(), |line| {
                    line.child(controls.button(
                        &format!("engineering-recap-{index}"),
                        "Recap",
                        Action::OpenRecent(item.clone()),
                        read,
                        None,
                    ))
                })
                .when(card.can_stop_passive(), |line| {
                    line.child(meta("Open to stop or recover", p).text_color(rgb(p.warning_ink)))
                });
            list = list.child(line);
        }
        if page.cursor.is_some() {
            list =
                list.child(controls.review_action("next", "Next page", Event::Next, read, &scope));
        }
    } else if reader.queued.is_none() && view.engineering.issue.is_none() {
        list = list.child(meta(
            if read {
                "Refresh to load saved meetings."
            } else {
                "Checking meeting history…"
            },
            p,
        ));
    }
    list.into_any_element()
}

impl Desktop {
    pub(in crate::gpui_host::meeting) fn engineering_entry(
        &self,
        id: &str,
        p: ShellPalette,
    ) -> Stateful<Div> {
        let reader = &self.meeting.as_ref().unwrap().engineering;
        let scope = Scope::capture(reader, &self.state);
        Controls {
            tx: &self.sender,
            palette: p,
        }
        .review_action(
            "open",
            "Engineering review",
            Event::Open(id.into()),
            can_read(&self.state),
            &scope,
        )
    }

    pub(in crate::gpui_host::meeting) fn engineering_home(
        &self,
        prefs: &Preferences,
        window: &Window,
        cx: &App,
        p: ShellPalette,
    ) -> Home<'_> {
        let state = &self.state;
        let panel = self.meeting.as_ref().unwrap();
        let reader = &panel.engineering;
        let controls = Controls {
            tx: &self.sender,
            palette: p,
        };
        let scope = Scope::capture(reader, state);
        let joining =
            panel.link_editor_open && !self.field_text("meeting-home-url-input").trim().is_empty();
        let host = if state.connection.revision().is_none() {
            "Offline".into()
        } else if local_runtime(state) {
            "This Mac".into()
        } else {
            state
                .settings
                .shared_endpoint
                .as_deref()
                .and_then(|url| url::Url::parse(url).ok())
                .and_then(|url| url.host_str().map(view::safe_text))
                .unwrap_or_else(|| "Remote runtime".into())
        };
        let route = match self.voice_capabilities() {
            Some(caps) => format!(
                "{} · {} · {} · {}",
                caps.default_provider
                    .as_deref()
                    .unwrap_or("Provider not reported"),
                caps.default_model
                    .as_deref()
                    .unwrap_or("Model not reported"),
                caps.default_profile
                    .as_deref()
                    .unwrap_or("Account profile not reported"),
                caps.default_voice
                    .as_deref()
                    .unwrap_or("Voice not reported")
            ),
            None => "Waiting for meeting settings".into(),
        };
        let speaker = self
            .main_window
            .and_then(|main| main.read(cx).ok()?.0.as_ref())
            .unwrap_or(self)
            .voice
            .prefs
            .output
            .as_ref()
            .map_or("System default", |out| &out.name);
        let account = self.project_snapshot(cx);
        let selected = account
            .as_deref()
            .and_then(|main| project_session(main, state));
        let ready = can_write(state, reader) && selected.is_some();
        let audience = if !joining {
            "Private capture · Sharing starts after host consent. No participant joins."
        } else if panel.speaking {
            "Visible participant · Speech enabled. Everyone in Meet can hear it."
        } else {
            "Visible participant · Speaking off. Private Session work stays out of Meet."
        };
        let issue = if joining {
            join_issue(&state.meeting, panel)
        } else {
            None
        };
        let setup = column()
            .w_full()
            .max_w(px(680.))
            .gap_1()
            .items_center()
            .child(words(audience, p))
            .child(meta(
                format!("{host} · {} · Speaker: {speaker}", prefs.language.label()),
                p,
            ))
            .child(meta(route, p))
            .when_some(issue, |body, reason| body.child(warning(reason, p)))
            .child(meta(
                "Saving, recap and private analysis need separate access.",
                p,
            ));
        let audio = if window.viewport_size().width < px(640.) {
            "Private voice test"
        } else {
            "Voice & audio · private test"
        };
        let actions = column()
            .gap_1()
            .child(
                row()
                    .gap_2()
                    .child(
                        controls
                            .review_action(
                                "import",
                                "Import recording",
                                Event::Import,
                                ready,
                                &scope,
                            )
                            .border_1()
                            .border_color(rgb(p.field_edge))
                            .rounded(px(6.))
                            .min_h(px(40.))
                            .px_3(),
                    )
                    .child(controls.review_action(
                        "passive",
                        "Passive recording",
                        Event::Passive,
                        ready && local_runtime(state),
                        &scope,
                    ))
                    .child(self.button(
                        "meeting-engineering-audio",
                        audio,
                        None,
                        HostAction::OpenScreen(28),
                    )),
            )
            .when(selected.is_none(), |body| body.child(meta(PROJECT, p)))
            .when(!local_runtime(state), |body| {
                body.child(meta("Start passive recording on the runtime computer.", p))
            });
        Home {
            state,
            panel,
            setup,
            joining,
            compatible: issue.is_none(),
            actions,
        }
    }

    pub(in crate::gpui_host::meeting) fn engineering_surface(
        &mut self,
        window: &mut Window,
        cx: &mut App,
        p: ShellPalette,
    ) -> AnyElement {
        let mut panel = self.meeting.take().unwrap();
        let state = self.state.clone();
        let result = if panel.engineering.form.is_some() {
            self.edit_engineering(&mut panel.engineering, &state, window, cx, p)
        } else {
            self.review_engineering(&mut panel, &state, window, cx, p)
        };
        self.meeting = Some(panel);
        result
    }

    fn edit_engineering(
        &mut self,
        reader: &mut Reader,
        state: &State,
        window: &mut Window,
        cx: &mut App,
        p: ShellPalette,
    ) -> AnyElement {
        let view = &state.meeting;
        let scope = Scope::capture(reader, state);
        let sender = self.sender.clone();
        let controls = Controls {
            tx: &sender,
            palette: p,
        };
        let page = reader.read(&view.engineering);
        let card = page.and_then(single_card);
        let form = reader.form.as_ref().unwrap();
        let input = form.field();
        let value = input.map_or_else(String::new, |field| self.field_text(field));
        let package = value.trim().starts_with("yminutes://");
        let account = self.project_snapshot(cx);
        let owner = account
            .as_deref()
            .and_then(|main| project_session(main, state));
        let (title, label, initial, button, explanation) = match &form.edit {
            Edit::Import => (
                "Import recording",
                "Project recording path or YMinutes package",
                "",
                "Import",
                "Use a project file or a scoped yminutes:// package. A package reuses existing evidence without retranscription.",
            ),
            Edit::Passive => (
                "Passive recording",
                "Device ID on the runtime computer",
                "",
                "Start recording",
                "No participant joins. Select a source, its device and the provider that receives it. Stop here to save the recording.",
            ),
            Edit::Rename(..) => (
                "Rename meeting",
                "Meeting title",
                card.map_or("", |c| &c.meeting.title),
                "Save title",
                "Use up to 120 characters on one line.",
            ),
            Edit::Delete(..) => (
                "Delete meeting?",
                "",
                "",
                "Delete meeting",
                "This removes the saved meeting and its evidence from YCoding. This cannot be undone.",
            ),
            Edit::Correct(_, id, _) => (
                "Correct evidence",
                "Corrected text",
                page.and_then(|page| moment(page, id).ok())
                    .map_or("", |m| &m.segment.text),
                "Save correction",
                "The original stays available. Findings that use this evidence will need review.",
            ),
        };
        let deleting = matches!(form.edit, Edit::Delete(..));
        let capturing = matches!(form.edit, Edit::Passive);
        let importing = matches!(form.edit, Edit::Import);
        let mut body = column()
            .w_full()
            .max_w(px(640.))
            .mx_auto()
            .px(px(20.))
            .py(px(24.))
            .gap_3()
            .child(meta(format!("Private · {}", project(page, view)), p))
            .child(heading(title, p))
            .when_some(card.filter(|_| !importing && !capturing), |body, card| {
                body.child(words(&card.meeting.title, p))
                    .child(meta(card.detail(), p))
            })
            .child(words(explanation, p));
        if capturing {
            body = body.child(
                row().children(
                    [
                        ("remote", "Remote audio"),
                        ("mic", "Microphone"),
                        ("screen", "Screen"),
                    ]
                    .map(|(id, name)| {
                        controls.option(id, name, Event::Track(id), form.track == Some(id), &scope)
                    }),
                ),
            );
        }
        if let Some(id) = input {
            body = body.child(self.meeting_field(id, label, initial, p, window, cx));
        }
        if capturing || importing && !package {
            body = body
                .child(meta("Provider · required for new media", p))
                .child(
                    row().children([("google", "Google Live"), ("openai", "OpenAI")].map(
                        |(id, name)| {
                            controls.option(
                                id,
                                name,
                                Event::Provider(id),
                                form.provider == Some(id),
                                &scope,
                            )
                        },
                    )),
                );
        }
        if package && importing {
            body = body.child(meta(
                "YMinutes package · no recording sent to a provider",
                p,
            ));
        }
        let mut enabled = can_write(state, reader);
        if (capturing || importing) && (owner.is_none() || owner != form.owner.as_deref()) {
            enabled = false;
            body = body.child(warning(
                "The project Session changed. Go back and reopen this form from the correct Session.",
                p,
            ));
        }
        if capturing && form.track == Some("screen") && form.provider == Some("openai") {
            enabled = false;
            body = body.child(warning(
                "Screen capture needs Google Live. Switch provider or choose an audio source.",
                p,
            ));
        }
        if capturing && !local_runtime(state) {
            enabled = false;
            body = body.child(warning(
                "Use the runtime computer for passive recording.",
                p,
            ));
        }
        body = body.children(feedback(reader, state, p));
        if reader.read_failed
            || view.engineering.issue.is_some()
            || view.engineering.revision.is_none()
        {
            body = body.child(controls.review_action(
                "refresh",
                "Refresh",
                Event::Refresh,
                can_refresh(state, reader),
                &scope,
            ));
        }
        let form = reader.form.as_mut().unwrap();
        let cancel = form
            .cancel
            .get_or_insert_with(|| cx.focus_handle().tab_stop(true))
            .clone();
        if std::mem::take(&mut form.focus) {
            if let Some(id) = input {
                self.focus_field(id, window, cx);
            } else {
                window.focus(&cancel, cx);
            }
        }
        let save = if deleting {
            controls
                .review_action("save", button, Event::Save, enabled, &scope)
                .text_color(rgb(p.danger_ink))
        } else {
            controls.primary_review("save", button, Event::Save, enabled, &scope)
        };
        body = body.child(
            row()
                .gap_2()
                .child(
                    controls
                        .review_action("back", "Cancel", Event::Back, true, &scope)
                        .track_focus(&cancel),
                )
                .child(save),
        );
        scroll_panel("meeting-engineering-editor", body)
            .track_scroll(&form.scroll)
            .role(Role::Group)
            .aria_label(title)
            .into_any_element()
    }
}
