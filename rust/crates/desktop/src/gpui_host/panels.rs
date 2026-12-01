use super::*;

impl Desktop {
    pub(super) fn settings_panel(&mut self, window: &mut Window, cx: &mut App) -> Div {
        let state = self.state.clone();
        let mut panel = column().child(title("Backend"));
        for (mode, label) in [
            (Mode::Shared, "Use a shared backend"),
            (Mode::Own, "Start my own backend"),
        ] {
            panel = panel.child(
                self.button(
                    label,
                    label,
                    Some(self.connection.mode == mode),
                    Action::Mode(mode),
                )
                .when(self.connection.mode == mode, |button| {
                    button.track_focus(&self.mode_focus)
                }),
            );
        }
        if view::shared_endpoint_visible(state.page, self.connection.mode) {
            let endpoint = self.connection.endpoint.clone();
            panel = panel
                .child("Shared endpoint (leave blank for managed discovery)")
                .child(self.field(
                    "endpoint",
                    "Shared backend endpoint",
                    &endpoint,
                    Some(Action::Connect),
                    window,
                    cx,
                ));
        }
        let phase = &state.connection.phase;
        let pending = matches!(
            phase,
            ui::ConnectionPhase::Connecting
                | ui::ConnectionPhase::Reconnecting
                | ui::ConnectionPhase::Ready { .. }
        );
        let changed = self.connection.changed || self.connection.mode != state.settings.mode;
        let connect = if matches!(phase, ui::ConnectionPhase::Failed(_)) && !changed {
            "Retry connection"
        } else if pending && changed {
            "Switch backend"
        } else {
            "Connect"
        };
        panel = panel.child(
            if !matches!(phase, ui::ConnectionPhase::Disconnecting) && (!pending || changed) {
                self.button("connect", connect, None, Action::Connect)
                    .into_any_element()
            } else {
                disabled(connect).into_any_element()
            },
        );
        if !matches!(
            phase,
            ui::ConnectionPhase::Idle | ui::ConnectionPhase::Disconnecting
        ) {
            panel = panel.child(self.button(
                "disconnect",
                "Disconnect",
                None,
                Action::Intent(Intent::Disconnect),
            ));
        }
        let mode = state.connection.mode.unwrap_or(state.settings.mode);
        panel = panel.child(match mode {
            Mode::Own => "Closing Desktop stops its private backend.",
            Mode::Shared => "Closing Desktop leaves its shared backend running.",
        });
        panel = panel.child(self.backend_settings_panel(&state));
        panel = panel.child(self.desktop_update_panel(&state));
        panel = panel.child(title("Appearance"));
        panel = panel
            .child(color_scheme_choices(
                self.appearance.theme,
                self.sender.clone(),
            ))
            .child(self.button(
                "animations",
                "Motion",
                Some(self.appearance.animations),
                Action::Presentation(PresentationChange::Animations(!self.appearance.animations)),
            ))
            .child(title("Session display"))
            .child(self.button(
                "thinking",
                "Show reasoning",
                Some(self.appearance.thinking),
                Action::Presentation(PresentationChange::Thinking(!self.appearance.thinking)),
            ));
        use crate::presentation::{CompanionLaunch, Grouping};
        for (grouping, label) in [
            (Grouping::Auto, "Group consecutive tool calls"),
            (Grouping::Separate, "Show each tool call separately"),
        ] {
            panel = panel.child(self.button(
                label,
                label,
                Some(self.appearance.grouping == grouping),
                Action::Presentation(PresentationChange::Grouping(grouping)),
            ));
        }
        panel = panel.child(title("Session companion at launch"));
        for (choice, label) in [
            (
                CompanionLaunch::Auto,
                "Open when the window is wide enough to dock",
            ),
            (CompanionLaunch::Hide, "Closed"),
        ] {
            panel = panel.child(self.button(
                label,
                label,
                Some(self.appearance.companion == choice),
                Action::Presentation(PresentationChange::CompanionLaunch(choice)),
            ));
        }
        panel = panel.child(title("Attention"));
        if let Some(notice) = self.attention_output.authorization.notice() {
            panel = panel.child(notice);
        }
        let attention = self.attention_output.settings;
        for (label, value, settings, enabled) in [
            (
                "Enable attention",
                attention.enabled,
                preferences::Attention {
                    enabled: !attention.enabled,
                    ..attention
                },
                true,
            ),
            (
                "Native attention notifications",
                attention.notifications,
                preferences::Attention {
                    notifications: !attention.notifications,
                    ..attention
                },
                attention.enabled,
            ),
            (
                "Attention sound",
                attention.sound,
                preferences::Attention {
                    sound: !attention.sound,
                    ..attention
                },
                attention.enabled,
            ),
        ] {
            if enabled {
                panel = panel.child(self.button(
                    label,
                    label,
                    Some(value),
                    Action::Attention(settings),
                ));
            } else {
                panel = panel.child(disabled(label));
            }
        }
        let volume = (attention.volume * 100.).round().clamp(0., 100.) as u8;
        panel = panel.child(format!("Sound volume: {volume}%"));
        if attention.enabled && attention.sound {
            let mut volumes = div()
                .id("attention-volume")
                .flex()
                .flex_wrap()
                .gap_1()
                .role(Role::Group)
                .aria_label("Sound volume");
            for step in (0..=100).step_by(5) {
                volumes = volumes.child(self.button(
                    format!("volume-{step}"),
                    format!("{step}%"),
                    Some(volume == step),
                    Action::Attention(preferences::Attention {
                        volume: f64::from(step) / 100.,
                        ..attention
                    }),
                ));
            }
            panel = panel.child(volumes);
        }
        panel = panel.child(title("Keyboard shortcuts"));
        for row in self.shortcuts.rows(true) {
            let assignment = if row.chords.is_empty() {
                "Unassigned".to_owned()
            } else {
                row.chords.join(", ")
            };
            panel = panel.child(self.button(
                format!("shortcut-{}", row.id),
                format!("{} · {assignment}", row.label),
                Some(row.selected),
                Action::SelectShortcut(row.id),
            ));
        }
        panel = panel.child(ShortcutEditor::hint(true));
        for (label, action, enabled) in [
            (
                if self.shortcuts.recording() {
                    "Stop recording"
                } else {
                    "Record shortcut"
                },
                Action::RecordShortcut,
                true,
            ),
            (
                "Unbind",
                Action::ShortcutChange(keyboard::Change::Unbind),
                self.shortcuts.can_unbind(),
            ),
            (
                "Use default",
                Action::ShortcutChange(keyboard::Change::Reset),
                self.shortcuts.can_use_default(),
            ),
            (
                "Reset all shortcuts",
                Action::ResetShortcuts,
                self.shortcuts.can_reset_all(),
            ),
        ] {
            if enabled {
                panel = panel.child(self.button(label, label, None, action));
            } else {
                panel = panel.child(disabled(label));
            }
        }
        if let Some(error) = self.shortcuts.error() {
            panel = panel.child(view::safe_text(error));
        }
        panel
            .child(title("Models & Providers"))
            .child(
                self.button(
                    "settings-providers",
                    "Open providers",
                    None,
                    Action::System(management::Tab::Providers),
                )
                .track_focus(&self.settings_service_focus[0]),
            )
            .child(title("MCP"))
            .child(
                self.button(
                    "settings-mcp",
                    "Open MCP servers",
                    None,
                    Action::System(management::Tab::Mcp),
                )
                .track_focus(&self.settings_service_focus[1]),
            )
            .child(title(management::TITLE))
            .children(
                management::Tab::ALL
                    .into_iter()
                    .filter(|tab| tab.service().is_none())
                    .map(|tab| self.button(tab.label(), tab.label(), None, Action::System(tab))),
            )
    }

    fn desktop_update_panel(&self, state: &State) -> Div {
        let panel = column().gap_1().child(title("Updates")).child(format!(
            "Current Desktop version {}",
            crate::application::APP_VERSION
        ));
        if state.desktop_update == Read::Loading {
            return panel.child(
                div()
                    .id("desktop-update-checking")
                    .role(Role::Status)
                    .child("Checking for updates…"),
            );
        }
        let mut panel = panel.child(self.button(
            "check-for-desktop-updates",
            "Check for updates",
            None,
            Action::Intent(Intent::CheckForUpdates),
        ));
        panel = match &state.desktop_update {
            Read::Ready(release) => {
                let status = if release.available {
                    format!("Update available · v{}", release.version)
                } else {
                    format!(
                        "No newer Desktop release reported · v{} is latest",
                        release.version
                    )
                };
                let mut report = column().gap_1().child(
                    div()
                        .id("desktop-update-result")
                        .role(Role::Status)
                        .child(status),
                );
                if release.available && !release.desktop_artifacts_listed {
                    report = report.child("This release does not list both the Desktop archive and its checksum manifest.");
                }
                if !release.notes.is_empty() {
                    report = report.child(view::safe_text(&release.notes));
                }
                report = report.child(self.button(
                    "desktop-release-page",
                    "Open release page",
                    None,
                    Action::OpenDesktopRelease,
                ));
                panel.child(report)
            }
            Read::Failed(error) => panel.child(
                div()
                    .id("desktop-update-error")
                    .role(Role::Alert)
                    .child(view::safe_text(error)),
            ),
            _ => panel.child("Not checked yet"),
        };
        panel
    }

    fn backend_settings_panel(&self, state: &State) -> Div {
        use ui::BackendSettingsChange;
        let mut panel = column()
            .gap_1()
            .child(title("Backend settings"))
            .child(self.button(
                "refresh-backend-settings",
                "Refresh backend settings",
                None,
                Action::BackendSettingsRefresh,
            ));
        if let Some(notice) = &state.backend_settings_notice {
            panel = panel.child(
                div()
                    .id("backend-settings-status")
                    .role(Role::Status)
                    .child(view::safe_text(notice)),
            );
        }
        if state.backend_settings_busy {
            panel = panel.child(
                div()
                    .id("backend-settings-working")
                    .role(Role::Status)
                    .child("Applying change…"),
            );
        }

        let Some(current) = view::visible(&state.backend_settings, state.connection.revision())
            .filter(|settings| settings.source == self.system_source())
        else {
            return panel.child(view::unavailable(
                &state.backend_settings,
                "Backend settings",
            ));
        };

        let enabled = !state.backend_settings_busy && !state.backend_settings_review;
        panel = panel.child(title("Keep machine awake"));
        panel = match &current.keep_awake {
            Read::Ready(value) => {
                let state = match value.manual {
                    Some(true) => "Manual keep awake is on.",
                    Some(false) => "Manual keep awake is off.",
                    None if value.state == "unsupported" => {
                        "Keep awake is unsupported on this machine."
                    }
                    None => "Keep awake is unavailable.",
                };
                let mut region = column().child(state);
                if let Some(message) = &value.message {
                    region = region.child(view::safe_text(message));
                }
                if value.defer_hold == Some(true) {
                    region = region.child("A Session deferral is keeping the machine awake.");
                }
                if enabled
                    && let Some(manual) = value.manual
                    && matches!(value.state.as_str(), "on" | "off")
                {
                    region = region.child(self.button(
                        "manual-keep-awake",
                        "Manual keep awake",
                        Some(manual),
                        Action::BackendSettingsChange(BackendSettingsChange::KeepAwake(!manual)),
                    ));
                }
                panel.child(region)
            }
            Read::Failed(error) => panel.child(view::safe_text(error)),
            _ => panel,
        };
        panel = panel.child(title("Latency diagnostics"));
        panel = match &current.telemetry {
            Read::Ready(consent) => {
                let mut region = column().child(match consent {
                    Some(true) => "Retention enabled",
                    Some(false) => "Retention disabled",
                    None => "Consent undecided",
                });
                if enabled {
                    for (allow, label) in [
                        (true, "Allow latency diagnostics"),
                        (false, "Do not allow latency diagnostics"),
                    ] {
                        if *consent != Some(allow) {
                            region = region.child(self.button(
                                label,
                                label,
                                None,
                                Action::BackendSettingsChange(BackendSettingsChange::Telemetry(
                                    allow,
                                )),
                            ));
                        }
                    }
                }
                panel.child(region)
            }
            Read::Failed(error) => panel.child(view::safe_text(error)),
            _ => panel,
        };
        match &current.samples {
            Read::Ready(samples) if samples.is_empty() => {
                panel = panel.child("No latency samples reported.")
            }
            Read::Ready(samples) => {
                for sample in samples {
                    let kind = view::safe_text(&sample.kind);
                    panel = panel.child(
                        sample
                            .duration_ms
                            .map_or_else(|| kind.clone(), |ms| format!("{kind} · {ms:.1} ms")),
                    );
                }
            }
            Read::Failed(error) => panel = panel.child(view::safe_text(error)),
            _ => {}
        }
        panel = panel.child(title("Saved permissions"));
        if state.chat.session.is_none() {
            panel = panel.child(self.button(
                "permission-folder",
                "Choose working folder",
                None,
                Action::ChooseFolder,
            ));
        }
        match &current.saved_permissions {
            Read::Ready(items) if items.is_empty() => panel.child("No saved permissions."),
            Read::Ready(items) => {
                for (index, item) in items.iter().enumerate() {
                    let label = format!(
                        "{} · {}",
                        view::safe_text(&item.action),
                        view::safe_text(&item.resource)
                    );
                    panel = panel.child(label);
                    if enabled {
                        panel = panel.child(self.button(
                            format!("permission-remove-{index}"),
                            "Remove saved permission",
                            None,
                            Action::BackendSettingsChange(BackendSettingsChange::RemovePermission(
                                item.id.clone(),
                            )),
                        ));
                    }
                }
                panel
            }
            Read::Failed(error) => panel.child(view::safe_text(error)),
            _ => panel,
        }
    }

    pub(super) fn sessions_panel(&self, state: &State) -> Div {
        let revision = state.connection.revision();
        let mut panel = column();
        let Some((revision, page)) = revision.zip(view::visible(&state.sessions, revision)) else {
            return panel.child(view::unavailable(&state.sessions, "Sessions"));
        };
        let items = page
            .items
            .iter()
            .filter(|row| row.ordinary)
            .collect::<Vec<_>>();
        let labels = ["All", "Waiting", "Running", "Unknown"];
        let mut filters = div().flex().flex_wrap().gap_1();
        for (index, label) in labels.into_iter().enumerate() {
            let count = items
                .iter()
                .filter(|row| index == 0 || view::session_status(row) == label)
                .count();
            filters = filters.child(self.button(
                format!("session-status-{label}"),
                format!("{label} ({count})"),
                Some(index == self.session_filter),
                Action::SessionFilter(index),
            ));
        }
        panel = panel
            .child(filters)
            .child(format!(
                "{} loaded · {} pinned",
                items.len(),
                items.iter().filter(|row| row.pinned).count()
            ))
            .child(self.button(
                "pin-mode",
                if self.pin_mode {
                    "Done pinning"
                } else {
                    "Manage pins"
                },
                Some(self.pin_mode),
                Action::PinMode,
            ))
            .child(self.button(
                "overview-new",
                "New Chat",
                None,
                Action::Intent(Intent::NewChat),
            ))
            .child(self.button(
                "overview-workspaces",
                "Open Workspaces",
                None,
                Action::Intent(Intent::Show(Page::Workspaces)),
            ));
        let mut empty = true;
        for row in items.into_iter().filter(|row| {
            self.session_filter == 0 || view::session_status(row) == labels[self.session_filter]
        }) {
            empty = false;
            let (label, intent) = if self.pin_mode {
                (view::pin_label(row), view::pin_intent(revision, row))
            } else {
                (
                    view::safe_text(&row.title),
                    Intent::SelectSession {
                        revision,
                        session_id: row.id.clone(),
                    },
                )
            };
            panel = panel
                .child(self.button(
                    format!("overview-session-{}", row.id),
                    label,
                    self.pin_mode.then_some(row.pinned),
                    Action::Intent(intent),
                ))
                .child(format!(
                    "{}{} · {}",
                    view::session_status(row),
                    if row.pinned { " · Pinned" } else { "" },
                    row.directory
                        .as_deref()
                        .map_or_else(String::new, view::safe_text)
                ));
        }
        if empty {
            panel = panel.child("No Sessions found.");
        }
        if let Some(cursor) = &page.next {
            panel = panel.child(self.button(
                "overview-more",
                "Load more Sessions",
                None,
                Action::Intent(Intent::MoreSessions {
                    revision,
                    cursor: cursor.clone(),
                }),
            ));
        }
        panel
    }

    pub(super) fn directories_panel(&self, state: &State) -> Div {
        let mut panel = column().child(title("Workspace for the new chat"));
        if self.draft.locked() {
            return panel.child("The draft is locked until sending finishes.");
        }
        panel = panel
            .child(self.button(
                "workspace-default",
                "Server default workspace",
                Some(self.draft.directory.is_none()),
                Action::Directory(None),
            ))
            .child(self.button(
                "choose-folder",
                "Choose folder…",
                None,
                Action::ChooseFolder,
            ));
        if let Some(dirs) = view::visible(&state.chat.directories, state.connection.revision()) {
            for (index, dir) in dirs.iter().enumerate() {
                panel = panel.child(self.button(
                    format!("directory-{index}"),
                    format!(
                        "{} · {}",
                        view::safe_text(&dir.name),
                        view::safe_text(&dir.path)
                    ),
                    Some(self.draft.directory.as_ref() == Some(&dir.path)),
                    Action::Directory(Some(dir.path.clone())),
                ));
            }
            if self
                .draft
                .directory
                .as_ref()
                .is_some_and(|path| !dirs.iter().any(|dir| &dir.path == path))
            {
                panel = panel.child("Previous workspace (unavailable)");
            }
        } else {
            panel = panel.child(view::unavailable(&state.chat.directories, "Workspaces"));
        }
        panel
    }

    pub(super) fn apply_model(&mut self) {
        let Some(revision) = self.state.connection.revision() else {
            return;
        };
        let Some(identity) = self.model.clone() else {
            return;
        };
        let choice = ui::ModelChoice {
            identity,
            profile: self.profile.clone(),
            variant: self.variant.clone(),
        };
        let source = self.model_source();
        if let ui::ModelSource::Session(session) = &source {
            if let Some(intent) = view::switch_model(&self.state, revision, session, choice) {
                self.write(intent);
            } else {
                self.notice = Some(
                    "Stop any running chat and refresh the model list before switching.".into(),
                );
            }
        } else if !self.draft.locked()
            && view::visible(&self.state.models, Some(revision)).is_some_and(|catalog| {
                catalog.source == source && view::listed_choice(catalog, &choice)
            })
        {
            self.draft.model = Some((revision, self.draft.directory.clone(), choice));
        }
    }

    pub(super) fn select_model(&mut self, choice: ui::ModelChoice) {
        self.model = Some(choice.identity);
        self.profile = choice.profile;
        self.variant = choice.variant;
    }

    fn staged_model_choice(&self) -> Option<&ui::ModelChoice> {
        let (revision, directory, choice) = self.draft.model.as_ref()?;
        (Some(*revision) == self.state.connection.revision() && directory == &self.draft.directory)
            .then_some(choice)
    }

    fn model_prior<'a>(
        &'a self,
        catalog: &'a ui::ModelCatalog,
    ) -> Option<(&'a ui::ModelIdentity, Option<&'a str>, Option<&'a str>)> {
        if let Some(identity) = &self.model {
            return Some((identity, self.profile.as_deref(), self.variant.as_deref()));
        }
        let choice = match catalog.source {
            ui::ModelSource::Session(_) => catalog.current.as_ref(),
            ui::ModelSource::Directory(_) => {
                self.staged_model_choice().or(catalog.default.as_ref())
            }
        }?;
        Some((
            &choice.identity,
            choice.profile.as_deref(),
            choice.variant.as_deref(),
        ))
    }

    fn recent_models(&self) -> &[(u64, ui::ModelChoice)] {
        self.state
            .recent_models
            .as_ref()
            .filter(|recent| Some(recent.revision) == self.state.connection.revision())
            .map_or(&[], |recent| recent.value.as_slice())
    }

    pub(super) fn model_key(&mut self, command: InputCommand) {
        let Some(catalog) = view::visible(&self.state.models, self.state.connection.revision())
            .filter(|catalog| catalog.source == self.model_source())
        else {
            return;
        };
        let rows = crate::model_picker::rows(
            &catalog.items,
            self.recent_models(),
            &self.field_text("model-search"),
        );
        let Some(last) = rows.len().checked_sub(1) else {
            return;
        };
        let current = self
            .model_cursor
            .as_ref()
            .and_then(|key| rows.iter().position(|row| row.key() == *key));
        let index = match command {
            InputCommand::Up => current
                .filter(|index| *index > 0)
                .map_or(last, |index| index - 1),
            InputCommand::Down => current
                .filter(|index| *index < last)
                .map_or(0, |index| index + 1),
            InputCommand::Home => 0,
            InputCommand::End => last,
            InputCommand::Enter => {
                let row = &rows[current.unwrap_or(0)];
                let choice =
                    crate::model_picker::choose(row.item, self.model_prior(catalog), row.recent);
                self.select_model(choice);
                return;
            }
            _ => return,
        };
        let headers = rows[..=index]
            .iter()
            .filter(|row| row.heading.is_some())
            .count();
        let all_heading = usize::from(rows[..=index].iter().any(|row| row.recent.is_none()));
        self.model_cursor = Some(rows[index].key());
        self.model_scroll
            .scroll_to_item(index + headers + all_heading);
    }

    pub(super) fn models_panel(&mut self, window: &mut Window, cx: &mut App) -> Div {
        let state = self.state.clone();
        let revision = state.connection.revision();
        let source = self.model_source();
        let Some(catalog) =
            view::visible(&state.models, revision).filter(|catalog| catalog.source == source)
        else {
            return column().child(view::unavailable(&state.models, "Model catalog"));
        };
        let identity = |model: &ui::ModelIdentity| {
            format!(
                "{} / {}",
                view::safe_text(&model.provider_id),
                view::safe_text(&model.id)
            )
        };
        let mut panel = column().child(title("Models"));
        if let Some(current) = &catalog.current {
            panel = panel.child(format!(
                "Current model: {} · {}",
                identity(&current.identity),
                view::safe_text(current.profile.as_deref().unwrap_or("provider default")),
            ));
        }
        if let Some(default) = &catalog.default {
            panel = panel.child(format!(
                "Backend default: {} · {}",
                identity(&default.identity),
                view::safe_text(default.profile.as_deref().unwrap_or("provider default")),
            ));
        }
        if let Some(choice) = self.staged_model_choice()
            && matches!(source, ui::ModelSource::Directory(_))
        {
            let profile = view::safe_text(choice.profile.as_deref().unwrap_or("provider default"));
            let variant = choice.variant.as_deref().map_or(String::new(), |value| {
                format!(" · {}", view::safe_text(value))
            });
            panel = panel
                .child(format!(
                    "New chat model: {} · {profile}{variant}",
                    identity(&choice.identity)
                ))
                .child(self.button(
                    "default-model",
                    "Use server default",
                    None,
                    Action::DefaultModel,
                ));
        }
        panel = panel.child("Search models").child(self.field(
            "model-search",
            "Search models",
            "",
            None,
            window,
            cx,
        ));
        let query = self.field_text("model-search");
        let rows = crate::model_picker::rows(&catalog.items, self.recent_models(), &query);
        let prior = self.model_prior(catalog);
        let mut list = div()
            .id("model-options")
            .flex()
            .flex_col()
            .min_w_0()
            .max_h(px(270.))
            .overflow_y_scroll()
            .track_scroll(&self.model_scroll);
        let mut all_heading = false;
        for row in &rows {
            if row.recent.is_none() && !all_heading {
                list = list.child(title("All Models").flex_none());
                all_heading = true;
            }
            if let Some(heading) = row.heading {
                list = list.child(title(&view::safe_text(heading)).flex_none());
            }
            let item = row.item;
            let choice = crate::model_picker::choose(item, prior, row.recent);
            let profile = match choice.profile.as_deref() {
                Some(name) if item.profiles.iter().any(|profile| profile.name == name) => {
                    view::safe_text(name)
                }
                Some(name) => format!("{} (unavailable)", view::safe_text(name)),
                None if item.enabled => "provider default".to_owned(),
                None if row.recent.is_some() => "provider default (unavailable)".to_owned(),
                None if item.profiles.is_empty() => "Unavailable".to_owned(),
                None => "Choose profile".to_owned(),
            };
            let context = crate::model_picker::context(item, choice.profile.as_deref());
            let key = row.key();
            let cursor = self.model_cursor.as_ref() == Some(&key);
            let selected = prior.is_some_and(|(model, name, _)| {
                model == &item.identity && name == choice.profile.as_deref()
            });
            let name = format!(
                "{} · {}",
                view::safe_text(&item.name),
                view::safe_text(&item.identity.id)
            );
            let accessible = format!(
                "{} · {} · {context} · {profile}",
                view::safe_text(&item.name),
                identity(&item.identity)
            );
            let sender = self.sender.clone();
            list = list.child(
                gpui_view::action_button_with_body(
                    format!("model-{key:?}"),
                    div()
                        .flex()
                        .min_w_0()
                        .gap_2()
                        .child(div().flex_1().min_w_0().truncate().child(name))
                        .child(
                            div()
                                .flex()
                                .flex_wrap()
                                .justify_end()
                                .gap_x_2()
                                .max_w(gpui::relative(0.72))
                                .min_w_0()
                                .child(div().flex_none().whitespace_nowrap().child(context))
                                .child(div().max_w_full().min_w_0().truncate().child(profile)),
                        ),
                    accessible,
                    Some(selected),
                    Rc::new(move || {
                        let _ = sender.send(Action::Model(choice.clone()));
                    }),
                )
                .flex_none()
                .tab_stop(false)
                .when(cursor, |row| row.underline()),
            );
        }
        panel = if rows.is_empty() {
            panel.child("No matching models.")
        } else {
            panel.child(list)
        };
        let Some(item) = catalog
            .items
            .iter()
            .find(|item| self.model.as_ref() == Some(&item.identity))
        else {
            return panel;
        };
        if !item.profiles.is_empty() || self.profile.is_some() {
            panel = panel.child(title("Profile"));
            if let Some(profile) = &self.profile
                && !item.profiles.iter().any(|item| &item.name == profile)
            {
                panel = panel.child(format!("{} (unavailable)", view::safe_text(profile)));
            }
            if item.enabled {
                panel = panel.child(self.button(
                    "no-profile",
                    "Use provider default",
                    Some(self.profile.is_none()),
                    Action::Profile(None),
                ));
            }
            for (index, profile) in item.profiles.iter().enumerate() {
                panel = panel.child(self.button(
                    format!("profile-{index}"),
                    view::safe_text(&profile.name),
                    Some(self.profile.as_ref() == Some(&profile.name)),
                    Action::Profile(Some(profile.name.clone())),
                ));
            }
        }
        let variants = view::variants(item, self.profile.as_deref());
        if let Some(variants) = variants.as_ref().filter(|values| !values.is_empty()) {
            panel = panel.child(title("Reasoning variant")).child(self.button(
                "default-variant",
                "Default variant",
                Some(self.variant.is_none()),
                Action::Variant(None),
            ));
            for (index, variant) in variants.iter().enumerate() {
                panel = panel.child(self.button(
                    format!("variant-{index}"),
                    view::safe_text(variant),
                    Some(self.variant.as_ref() == Some(variant)),
                    Action::Variant(Some(variant.clone())),
                ));
            }
        }
        let choice = ui::ModelChoice {
            identity: item.identity.clone(),
            profile: self.profile.clone(),
            variant: self.variant.clone(),
        };
        let (label, enabled) = match &source {
            ui::ModelSource::Session(session) => {
                if catalog.running {
                    panel = panel.child("Stop the chat before switching models.");
                }
                (
                    "Switch model",
                    revision.is_some_and(|revision| {
                        view::switch_model(&state, revision, session, choice.clone()).is_some()
                    }),
                )
            }
            ui::ModelSource::Directory(_) => (
                "Use for new chat",
                !self.draft.locked() && view::listed_choice(catalog, &choice),
            ),
        };
        if enabled {
            panel.child(self.button("apply-model", label, None, Action::ApplyModel))
        } else {
            panel.child(disabled(label))
        }
    }

    pub(super) fn system_panel(
        &mut self,
        tab: management::Tab,
        window: &mut Window,
        cx: &mut App,
    ) -> Div {
        let state = self.state.clone();
        let mut panel = column().child(title(management::TITLE)).child(
            self.button(
                "close-system",
                "Close system tools",
                None,
                Action::CloseSystem,
            )
            .track_focus(&self.system_close_focus),
        );
        let tabs = div()
            .flex()
            .flex_wrap()
            .gap_1()
            .children(management::Tab::ALL.map(|item| {
                self.button(
                    item.label(),
                    item.label(),
                    Some(item == tab),
                    Action::System(item),
                )
            }));
        panel = panel.child(tabs).child(self.button(
            "refresh-system",
            "Refresh status",
            None,
            Action::System(tab),
        ));
        if tab.service().is_some() && state.chat.session.is_none() {
            panel = panel.child(self.button(
                "service-folder",
                "Choose working folder",
                None,
                Action::ChooseFolder,
            ));
        }
        let Some((revision, system)) = state.connection.revision().and_then(|revision| {
            view::visible(&state.system, Some(revision))
                .filter(|system| system.source == self.system_source())
                .map(|system| (revision, system))
        }) else {
            return panel.child(view::unavailable(&state.system, management::TITLE));
        };
        let body = management::body_with_remote(
            system,
            tab,
            state.chat.session.as_ref().map(|row| row.id.as_str()),
            state.system_busy,
            state.remote_pending,
        );
        for (index, note) in body
            .notices
            .into_iter()
            .chain(body.note.map(str::to_owned))
            .enumerate()
        {
            panel = panel.child(
                div()
                    .id(format!("system-notice-{index}"))
                    .role(Role::Status)
                    .child(note),
            );
        }
        if tab.service().is_some() {
            if let Some(notice) = &state.service_notice {
                panel = panel.child(
                    div()
                        .id("service-status")
                        .role(Role::Status)
                        .child(view::safe_text(notice)),
                );
            }
            if state.system_busy {
                panel = panel.child(
                    div()
                        .id("service-working")
                        .role(Role::Status)
                        .child("Applying service action…"),
                );
            }
            panel = match tab {
                management::Tab::Providers => panel.child(self.provider_forms(system, window, cx)),
                management::Tab::Mcp => panel.child(self.mcp_forms(system, window, cx)),
                _ => panel,
            };
        }
        for row in body.rows {
            if matches!(row.title.as_str(), "Providers" | "MCP servers") {
                continue;
            }
            panel = panel
                .child(title(&view::safe_text(&row.title)))
                .child(view::display(&row.details));
        }
        for control in body.controls {
            if !control.enabled {
                panel = panel.child(disabled(&control.label));
                continue;
            }
            if matches!(
                &control.change,
                ui::SystemChange::IsolatedBrowserStart { .. }
            ) {
                panel = panel.child("Browser URL").child(self.field(
                    "browser-url",
                    "Isolated browser URL",
                    "",
                    None,
                    window,
                    cx,
                ));
            }
            let id = if matches!(&control.change, ui::SystemChange::RemoteSet(_)) {
                "remote-connection".to_owned()
            } else {
                control.label.clone()
            };
            panel = panel.child(self.button(
                id,
                control.label,
                None,
                Action::SystemChange(revision, system.source.clone(), control.change),
            ));
        }
        if matches!(
            tab,
            management::Tab::Browser | management::Tab::RemotePairing
        ) && system
            .pairing
            .as_ref()
            .is_some_and(|pairing| !pairing.active_at(management::now_ms()))
        {
            panel = panel.child(
                div()
                    .id("pairing-expired")
                    .role(Role::Status)
                    .child("Pair again to issue a new secret."),
            );
        }
        if let Some(pairing) = system
            .pairing
            .as_ref()
            .filter(|pairing| pairing.active_at(management::now_ms()))
            && matches!(
                tab,
                management::Tab::Browser | management::Tab::RemotePairing
            )
        {
            let revealed = self.pairing_revealed(revision, &system.source, pairing);
            panel = panel
                .child(if revealed {
                    view::safe_text(&pairing.secret)
                } else {
                    "••••••••••••••••".into()
                })
                .child(format!(
                    "Expires {}",
                    crate::usage::utc_timestamp(pairing.expires_at)
                ))
                .child(self.button(
                    "show-pairing",
                    if revealed {
                        "Hide pairing secret"
                    } else {
                        "Reveal pairing secret"
                    },
                    Some(revealed),
                    Action::Pairing(revision, system.source.clone(), pairing.clone(), false),
                ))
                .child(self.button(
                    "copy-pairing",
                    "Copy pairing secret",
                    None,
                    Action::Pairing(revision, system.source.clone(), pairing.clone(), true),
                ));
        }
        panel
    }

    pub(super) fn palette_panel(&mut self, window: &mut Window, cx: &mut App) -> Div {
        let mut panel = column()
            .flex_1()
            .min_h_0()
            .child(title("Commands"))
            .child(self.field("palette", "Search commands", "", None, window, cx))
            .child(self.button("close-commands", "Close commands", None, Action::Palette));
        let mut list = column();
        let actions = self.palette_actions();
        let mut index = 0;
        for (group, rows) in palette::sections(&actions, &self.palette.query) {
            list = list.child(title(group.label()));
            for action in rows {
                let context = action
                    .detail
                    .iter()
                    .chain(action.shortcut.iter())
                    .map(|text| format!(" · {text}"))
                    .collect::<String>();
                list = list.child(self.button(
                    format!("command-{}", action.id),
                    format!("{}{context}", action.label),
                    Some(index == self.palette.active),
                    Action::PaletteChoose(action.run.clone()),
                ));
                index += 1;
            }
        }
        if index == 0 {
            list = list.child("No matching commands.");
        }
        panel = panel.child(scroll_panel("command-list", list));
        panel
    }
}

fn color_scheme_choices(selected: &str, sender: mpsc::UnboundedSender<Action>) -> Div {
    let mut choices = div().flex().flex_wrap().gap_2();
    for (theme, name, description) in palette::THEMES {
        let mut preview = div().flex().gap_1();
        for &system_dark in if theme == "system" {
            &[false, true][..]
        } else {
            &[false][..]
        } {
            let colors = presentation::shell_palette(theme, system_dark);
            preview = preview.child(
                div()
                    .flex()
                    .w(px(84.))
                    .h(px(24.))
                    .rounded_sm()
                    .overflow_hidden()
                    .border_1()
                    .border_color(gpui::rgb(colors.subtle))
                    .bg(gpui::rgb(colors.canvas))
                    .child(
                        div()
                            .w(px(20.))
                            .border_r_1()
                            .border_color(gpui::rgb(colors.subtle))
                            .bg(gpui::rgb(colors.chrome)),
                    )
                    .child(
                        div()
                            .self_center()
                            .ml_2()
                            .w(px(32.))
                            .h(px(2.))
                            .bg(gpui::rgb(colors.ink)),
                    ),
            );
        }
        let body = div()
            .flex()
            .flex_col()
            .gap_1()
            .child(preview)
            .child(name)
            .child(div().text_sm().child(description));
        let sender = sender.clone();
        choices = choices.child(
            gpui_view::action_button_with_body(
                format!("color-scheme-{theme}"),
                body,
                format!("{name}. {description}"),
                Some(selected == theme),
                Rc::new(move || {
                    let _ = sender.send(Action::Presentation(PresentationChange::Theme(theme)));
                }),
            )
            .w(px(220.))
            .max_w_full(),
        );
    }
    div()
        .flex()
        .flex_col()
        .gap_1()
        .child("Color scheme")
        .child(choices)
}

#[cfg(test)]
mod appearance_tests {
    use super::*;

    #[gpui::test]
    fn settings_color_scheme_choices_activate_from_keyboard_and_pointer(
        cx: &mut gpui::TestAppContext,
    ) {
        struct Appearance(mpsc::UnboundedSender<Action>);

        impl Render for Appearance {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                color_scheme_choices("system", self.0.clone())
            }
        }

        let (sender, mut actions) = mpsc::unbounded_channel();
        let (_, cx) = cx.add_window_view(move |_, _| Appearance(sender));
        cx.simulate_resize(gpui::size(px(420.), px(600.)));
        let system = cx.debug_bounds("color-scheme-system").unwrap();
        let light = cx.debug_bounds("color-scheme-light").unwrap();
        assert!(light.top() >= system.bottom());

        cx.update(|window, cx| window.focus_next(cx));
        cx.simulate_keystrokes("enter");
        assert!(matches!(
            actions.try_recv(),
            Ok(Action::Presentation(PresentationChange::Theme("system")))
        ));

        cx.simulate_click(light.center(), Default::default());
        assert!(matches!(
            actions.try_recv(),
            Ok(Action::Presentation(PresentationChange::Theme("light")))
        ));
        assert!(actions.try_recv().is_err());
    }
}
