use super::*;

impl Desktop {
    pub(super) fn settings_panel(
        &mut self,
        window: &mut Window,
        cx: &mut App,
        palette: presentation::ShellPalette,
    ) -> Div {
        let state = self.state.clone();
        let mut machine = column().child(title("Machine"));
        for (mode, label) in [
            (Mode::Shared, "Use a shared backend"),
            (Mode::Own, "Start my own backend"),
        ] {
            machine = machine.child(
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
            machine = machine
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
        machine = machine.child(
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
            machine = machine.child(self.button(
                "disconnect",
                "Disconnect",
                None,
                Action::Intent(Intent::Disconnect),
            ));
        }
        let mode = state.connection.mode.unwrap_or(state.settings.mode);
        machine = machine.child(match mode {
            Mode::Own => "Closing Desktop stops its private backend.",
            Mode::Shared => "Closing Desktop leaves its shared backend running.",
        });
        machine = machine.child(self.backend_settings_panel(&state));
        let wide = window.viewport_size().width >= px(1280.);
        let machine = settings_primary_card(
            "settings-machine",
            "Machine & Backend",
            machine,
            palette,
            wide,
        );
        let updates = settings_primary_card(
            "settings-updates",
            "Updates",
            desktop_update_panel(
                &state.desktop_update,
                &state.connection.phase,
                (
                    self.update_relaunch_blocked(),
                    self.update_relaunch.attempted(),
                ),
                &self.updates_focus,
                self.sender.clone(),
            ),
            palette,
            wide,
        )
        .anchor_scroll(Some(self.updates_anchor.clone()));
        let mut panel = column().child(
            column()
                .gap_4()
                .when(wide, |row| row.flex_row().items_start())
                .child(machine)
                .child(updates),
        );
        panel = panel.child(title("Appearance"));
        panel = panel
            .child(
                self.button(
                    "open-appearance",
                    "Open Appearance",
                    None,
                    Action::OpenAppearance,
                )
                .track_focus(&self.settings_appearance_focus),
            )
            .child(self.button(
                "animations",
                "Motion",
                Some(self.appearance.animations),
                Action::Presentation(PresentationChange::Animations(!self.appearance.animations)),
            ))
            .child(session_display_choices(
                self.appearance,
                self.sender.clone(),
            ));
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

    pub(super) fn focus_updates(&self, window: &mut Window, cx: &mut App) {
        if !self.updates_focus.is_focused(window) {
            window.focus(&self.updates_focus, cx);
            self.updates_anchor.scroll_to(window, cx);
        }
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

        panel = panel.child(title("Operational monitoring · Machine"));
        panel = match &current.monitoring {
            Read::Ready(lines) => lines
                .iter()
                .fold(panel, |panel, line| panel.child(view::safe_text(line))),
            Read::Failed(error) => {
                panel.child(format!("Monitoring degraded: {}", view::safe_text(error)))
            }
            Read::Loading => panel.child("Monitoring loading…"),
            Read::Unavailable => panel.child("Monitoring unavailable."),
        };
        let enabled = !state.backend_settings_busy && !state.backend_settings_review;
        panel = panel.child(title("Keep machine awake"));
        panel = match &current.keep_awake {
            Read::Ready(value) => {
                let state = match (value.state.as_str(), value.manual) {
                    ("unsupported", _) => "Keep awake is unsupported on this machine.",
                    ("error", _) => "Keep awake is unavailable.",
                    (_, Some(true)) => "Manual keep awake is on.",
                    (_, Some(false)) => "Manual keep awake is off.",
                    (_, None) => "Keep awake is unavailable.",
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

    pub(super) fn sessions_panel(&self, state: &State, palette: presentation::ShellPalette) -> Div {
        sessions_panel_view(
            state,
            self.session_filter,
            self.pin_mode,
            &self.sender,
            palette,
        )
    }

    pub(super) fn dot_threads_panel(
        &mut self,
        state: &State,
        window: &mut Window,
        cx: &mut Context<Root>,
        palette: presentation::ShellPalette,
    ) -> Div {
        let mut panel = column().gap_3();
        let connected = state.connection.revision().is_some();
        let reconnecting = matches!(state.connection.phase, ui::ConnectionPhase::Reconnecting);
        if connected || reconnecting {
            let search_field = self.field(
                "dot-threads-search",
                "Search Dot threads",
                "",
                Some(Action::SearchDotThreads),
                window,
                cx,
            );
            let search_btn = if connected {
                self.button(
                    "overview-dot-threads-search",
                    "Search",
                    None,
                    Action::SearchDotThreads,
                )
            } else {
                gpui_view::disabled_button(
                    "overview-dot-threads-search".into(),
                    "Search",
                    "Search".into(),
                )
            };
            let refresh_btn = if connected {
                self.button(
                    "overview-dot-threads-refresh",
                    "Refresh",
                    None,
                    Action::Intent(Intent::RefreshDotThreads),
                )
            } else {
                gpui_view::disabled_button(
                    "overview-dot-threads-refresh".into(),
                    "Refresh",
                    "Refresh".into(),
                )
            };
            panel = panel.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().flex_1().min_w_0().child(search_field))
                    .child(search_btn)
                    .child(refresh_btn),
            );
        }
        panel.child(dot_threads_panel_view(state, &self.sender, palette))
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
        if self.model_profile_pending {
            return;
        }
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
        let Some(item) = view::visible(&self.state.models, self.state.connection.revision())
            .filter(|catalog| catalog.source == self.model_source())
            .and_then(|catalog| {
                catalog
                    .items
                    .iter()
                    .find(|item| item.identity == choice.identity)
            })
        else {
            return;
        };
        self.model_profile_pending = crate::model_picker::needs_profile(item, &choice);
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
        if self.model.is_some() {
            return;
        }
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
                let choice = crate::model_picker::choose(
                    &catalog.items,
                    row.item,
                    self.model_prior(catalog),
                    row.recent,
                );
                self.model_cursor = Some(row.key());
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
                view::safe_text(management::provider_display_name(
                    &model.provider_id,
                    view::visible(&state.system, revision),
                )),
                view::safe_text(
                    &catalog
                        .items
                        .iter()
                        .find(|item| item.identity == *model)
                        .map(|item| crate::model_picker::display_name(&catalog.items, item))
                        .unwrap_or_else(|| model.id.clone())
                )
            )
        };
        let mut panel = column().child(title("Models"));
        if let Some(current) = &catalog.current {
            panel = panel.child(format!("Current model: {}", identity(&current.identity),));
        }
        if let Some(default) = &catalog.default {
            panel = panel.child(format!("Backend default: {}", identity(&default.identity),));
        }
        if let Some(choice) = self.staged_model_choice()
            && matches!(source, ui::ModelSource::Directory(_))
        {
            let variant = choice.variant.as_deref().map_or(String::new(), |value| {
                format!(" · {}", view::safe_text(value))
            });
            panel = panel
                .child(format!(
                    "New chat model: {}{variant}",
                    identity(&choice.identity)
                ))
                .child(self.button(
                    "default-model",
                    "Use server default",
                    None,
                    Action::DefaultModel,
                ));
        }
        if self.model.is_none() {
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
                    let display = management::provider_display_name(
                        heading,
                        view::visible(&state.system, revision),
                    );
                    list = list.child(title(&view::safe_text(display)).flex_none());
                }
                let item = row.item;
                let choice = crate::model_picker::choose(&catalog.items, item, prior, row.recent);
                let context = crate::model_picker::context(item, choice.profile.as_deref());
                let context = (context != "Context unavailable").then_some(context);
                let key = row.key();
                let cursor = self.model_cursor.as_ref() == Some(&key);
                let selected = prior.is_some_and(|(model, _, _)| {
                    row.recent.is_none_or(|recent| {
                        prior.is_some_and(|(_, profile, _)| profile == recent.profile.as_deref())
                    }) && catalog
                        .items
                        .iter()
                        .find(|candidate| candidate.identity == *model)
                        .is_some_and(|candidate| {
                            candidate.identity.provider_id == item.identity.provider_id
                                && crate::model_picker::family(candidate)
                                    == crate::model_picker::family(item)
                        })
                });
                let name = format!(
                    "{} · {}",
                    view::safe_text(&crate::model_picker::display_name(&catalog.items, item)),
                    view::safe_text(crate::model_picker::family(item))
                );
                let name = if row.recent.is_some() {
                    format!(
                        "{} / {name}",
                        view::safe_text(management::provider_display_name(
                            &item.identity.provider_id,
                            view::visible(&state.system, revision),
                        )),
                    )
                } else {
                    name
                };
                let profile = row.recent.and_then(|recent| recent.profile.as_deref());
                let name = profile.map_or(name.clone(), |profile| {
                    format!("{name} · {}", view::safe_text(profile))
                });
                let accessible = if row.recent.is_some() {
                    name.clone()
                } else {
                    format!("{} · {name}", view::safe_text(&item.identity.provider_id))
                };
                let sender = self.sender.clone();
                list = list.child(
                    gpui_view::action_button_with_body(
                        format!("model-{key:?}"),
                        div()
                            .flex()
                            .min_w_0()
                            .gap_2()
                            .child(div().flex_1().min_w_0().truncate().child(name))
                            .when_some(context, |row, context| {
                                row.child(div().flex_none().whitespace_nowrap().child(context))
                            }),
                        accessible,
                        Some(selected),
                        Rc::new(move || {
                            let _ = sender.try_send(Action::Model(choice.clone()));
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
            return panel;
        }
        let Some(item) = catalog
            .items
            .iter()
            .find(|item| self.model.as_ref() == Some(&item.identity))
        else {
            return panel;
        };
        panel = panel
            .child(
                self.button(
                    "back-to-models",
                    "Back to models",
                    None,
                    Action::BackToModels,
                )
                .track_focus(&self.model_stage_focus),
            )
            .child(title(&view::safe_text(&crate::model_picker::display_name(
                &catalog.items,
                item,
            ))));
        let mut speeds = crate::model_picker::speeds(
            &catalog.items,
            item,
            self.profile.as_deref(),
            self.variant.as_deref(),
        )
        .peekable();
        if speeds.peek().is_some() {
            panel = panel.child(title("Model speed"));
            for (label, active, choice) in speeds {
                panel = panel.child(self.button(
                    format!("speed-{}", choice.identity.id),
                    label,
                    Some(active),
                    Action::ModelSpeed(choice),
                ));
            }
        }
        if self.model_profile_pending || usize::from(item.enabled) + item.profiles.len() > 1 {
            panel = panel.child(title("Select profile"));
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
        if self.model_profile_pending {
            return panel;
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

    fn system_change_button(
        &self,
        revision: u64,
        source: &ui::ModelSource,
        control: management::Control,
    ) -> AnyElement {
        if !control.enabled {
            return disabled(&control.label).into_any_element();
        }
        let id = if matches!(&control.change, ui::SystemChange::RemoteSet(_)) {
            "remote-connection".to_owned()
        } else {
            control.label.clone()
        };
        self.button(
            id,
            control.label,
            None,
            Action::SystemChange(revision, source.clone(), control.change),
        )
        .into_any_element()
    }

    pub(super) fn system_panel(
        &mut self,
        tab: management::Tab,
        window: &mut Window,
        cx: &mut App,
    ) -> Div {
        let state = self.state.clone();
        let providers = tab == management::Tab::Providers;
        let heading = match tab {
            management::Tab::Providers => "Connect providers",
            management::Tab::Dots => "Dots access",
            _ => management::TITLE,
        };
        let mut panel = column()
            .when(providers, |panel| {
                panel.w_full().max_w(px(880.)).mx_auto().p_3()
            })
            .child(title(heading))
            .child(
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
        panel = panel.child(tabs).when(!providers, |panel| {
            if state.system_busy
                || (tab == management::Tab::RemotePairing && state.remote_pending.is_some())
            {
                panel.child(disabled("Refresh status"))
            } else {
                panel.child(self.button(
                    "refresh-system",
                    "Refresh status",
                    None,
                    Action::RefreshSystem(tab),
                ))
            }
        });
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
            if providers {
                panel = panel.child(self.provider_forms(None, window, cx));
            }
            panel = panel.child(view::unavailable(&state.system, heading));
            if tab == management::Tab::Plugins {
                panel = panel.child(plugins_panel(management::PluginInventory::Missing));
            }
            return panel;
        };
        if tab == management::Tab::Plugins {
            return panel.child(plugins_panel(management::PluginInventory::from_view(Some(
                system,
            ))));
        }
        let issued_pairing = view::pairing(&state, revision, &system.source)
            .filter(|pairing| !self.pairing_suppressed(revision, &system.source, pairing));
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
                management::Tab::Providers => {
                    panel.child(self.provider_forms(Some(system), window, cx))
                }
                management::Tab::Mcp => panel.child(self.mcp_forms(system, window, cx)),
                _ => panel,
            };
        }
        let mut controls = body.controls.into_iter().peekable();
        if tab == management::Tab::Dots {
            while let Some(control) = controls
                .next_if(|control| matches!(control.change, ui::SystemChange::DotsAccess(_)))
            {
                panel = panel.child(self.system_change_button(revision, &system.source, control));
            }
            if state.system_busy {
                panel = panel.child(
                    div()
                        .id("dots-working")
                        .role(Role::Status)
                        .child("Applying Dots change…"),
                );
            }
            for (label, value) in management::dots_status_rows(system) {
                panel = panel.child(
                    column()
                        .gap_1()
                        .child(title(label))
                        .child(view::safe_text(&value)),
                );
            }
        }
        for row in body.rows {
            if tab == management::Tab::Dots
                || matches!(row.title.as_str(), "Providers" | "MCP servers")
            {
                continue;
            }
            panel = panel.child(title(&view::safe_text(&row.title))).child(
                if row.title == "Pairing" && issued_pairing.is_none() {
                    management::NO_PAIRING.into()
                } else {
                    view::display(&row.details)
                },
            );
        }
        for control in controls {
            if control.enabled
                && matches!(
                    &control.change,
                    ui::SystemChange::IsolatedBrowserStart { .. }
                )
            {
                panel = panel.child("Browser URL").child(self.field(
                    "browser-url",
                    "Isolated browser URL",
                    "",
                    None,
                    window,
                    cx,
                ));
            }
            panel = panel.child(self.system_change_button(revision, &system.source, control));
        }
        if matches!(
            tab,
            management::Tab::Browser | management::Tab::RemotePairing
        ) && issued_pairing.is_some_and(|pairing| !pairing.active_at(management::now_ms()))
        {
            panel = panel.child(
                div()
                    .id("pairing-expired")
                    .role(Role::Status)
                    .child("Pair again to issue a new secret."),
            );
        }
        if let Some(pairing) =
            issued_pairing.filter(|pairing| pairing.active_at(management::now_ms()))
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
            if let Some(feedback) = self.pairing_copy_feedback(revision, &system.source, pairing) {
                let role = if feedback == management::PairingCopy::Copied {
                    Role::Status
                } else {
                    Role::Alert
                };
                panel = panel.child(
                    div()
                        .id("pairing-copy-feedback")
                        .role(role)
                        .child(feedback.label()),
                );
            }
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

fn dot_threads_panel_view(
    state: &State,
    sender: &Sender<Action>,
    palette: presentation::ShellPalette,
) -> gpui::Stateful<Div> {
    let button =
        |id: String, text: String, label: String, pressed: Option<bool>, action: Action| {
            let sender = sender.clone();
            gpui_view::action_button(
                id,
                text,
                label,
                pressed,
                Rc::new(move || {
                    let _ = sender.try_send(action.clone());
                }),
            )
        };
    let mut panel = column()
        .id("dot-threads-overview-panel")
        .scene_probe("dot-threads-overview-panel")
        .debug_selector(|| "dot-threads-overview-panel".into())
        .gap_3();
    let Some((_, actionable_revision)) =
        view::displayable_at(&state.dot_threads, &state.connection)
    else {
        if state.connection.revision().is_none() {
            return panel.child("Dot threads unavailable. Connect to a backend first.");
        }
        return panel.child(view::unavailable(&state.dot_threads, "Dot threads"));
    };
    let groups = view::displayable_grouped_dot_threads(state);
    if groups.is_empty() {
        let message = if state.dot_threads_search.trim().is_empty() {
            "No Dot threads yet."
        } else {
            "No Dot threads match your search."
        };
        return panel.child(message);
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
        let section_id = format!("overview-dot-threads-{section_key}");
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
            .gap_2()
            .child(
                div()
                    .text_size(px(12.))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(rgb(palette.secondary_ink))
                    .child(format!("{heading} ({})", threads.len())),
            );
        for thread in threads {
            let selected = state.dot_thread.as_ref().is_some_and(|active| {
                active.thread_id == thread.thread_id
                    && actionable_revision.is_none_or(|revision| active.revision == revision)
            });
            let title = view::safe_text(thread.title());
            let pin_label = view::dot_thread_pin_label(&title, is_pinned);
            let archive_label = view::dot_thread_archive_label(&title, is_archived);
            let open_control = if actionable_revision.is_some() {
                button(
                    format!("overview-dot-thread-{}", thread.thread_id),
                    title.clone(),
                    format!("Open {title}"),
                    Some(selected),
                    Action::Intent(Intent::OpenDotThread(thread.thread_id.clone())),
                )
            } else {
                gpui_view::disabled_button(
                    format!("overview-dot-thread-{}", thread.thread_id),
                    &title,
                    format!("Open {title}"),
                )
            };
            let mut row = div()
                .flex()
                .items_center()
                .flex_wrap()
                .gap_2()
                .p_2()
                .rounded(px(6.))
                .bg(rgb(if selected {
                    palette.current
                } else {
                    palette.raised
                }))
                .border_1()
                .border_color(rgb(if selected {
                    palette.green_graphic
                } else {
                    palette.subtle
                }))
                .child(open_control)
                .child(gpui_view::dot_thread_badge(
                    &format!("overview-dot-thread-badge-{}", thread.thread_id),
                    palette,
                ));
            if let Some(status) = thread.status_label() {
                row = row.child(gpui_view::dot_status_badge(
                    &format!("overview-dot-thread-status-{}", thread.thread_id),
                    status,
                    palette,
                ));
            }
            let pin_text = if is_pinned { "Unpin" } else { "Pin" };
            let archive_text = if is_archived { "Unarchive" } else { "Archive" };
            let pin_control = if actionable_revision.is_some() {
                button(
                    format!("overview-pin-dot-thread-{}", thread.thread_id),
                    pin_text.into(),
                    pin_label,
                    Some(is_pinned),
                    Action::Intent(Intent::PinDotThread {
                        thread_id: thread.thread_id.clone(),
                        pinned: !is_pinned,
                    }),
                )
            } else {
                gpui_view::disabled_button(
                    format!("overview-pin-dot-thread-{}", thread.thread_id),
                    pin_text,
                    pin_label,
                )
            };
            let archive_control = if actionable_revision.is_some() {
                button(
                    format!("overview-archive-dot-thread-{}", thread.thread_id),
                    archive_text.into(),
                    archive_label,
                    Some(is_archived),
                    Action::Intent(Intent::ArchiveDotThread {
                        thread_id: thread.thread_id.clone(),
                        archived: !is_archived,
                    }),
                )
            } else {
                gpui_view::disabled_button(
                    format!("overview-archive-dot-thread-{}", thread.thread_id),
                    archive_text,
                    archive_label,
                )
            };
            row = row.child(pin_control).child(archive_control);
            group = group.child(row);
        }
        panel = panel.child(group);
    }
    panel
}

fn sessions_panel_view(
    state: &State,
    session_filter: usize,
    pin_mode: bool,
    sender: &Sender<Action>,
    palette: presentation::ShellPalette,
) -> Div {
    let button = |id: String, label: String, pressed: Option<bool>, action: Action| {
        let sender = sender.clone();
        gpui_view::action_button(
            id,
            label.clone(),
            label,
            pressed,
            Rc::new(move || {
                let _ = sender.try_send(action.clone());
            }),
        )
    };
    let mut panel = column();
    let Some((page, actionable_revision)) =
        view::displayable_at(&state.sessions, &state.connection)
    else {
        return panel.child(view::unavailable(&state.sessions, "Sessions"));
    };
    let items = page
        .items
        .iter()
        .filter(|row| view::session_listed(row))
        .collect::<Vec<_>>();
    let labels = ["All", "Waiting", "Running", "Unknown"];
    let mut filters = div().flex().flex_wrap().gap_1();
    for (index, label) in labels.into_iter().enumerate() {
        let count = items
            .iter()
            .filter(|row| index == 0 || view::session_status(row) == label)
            .count();
        filters = filters.child(button(
            format!("session-status-{label}"),
            format!("{label} ({count})"),
            Some(index == session_filter),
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
        .child(button(
            "pin-mode".into(),
            if pin_mode {
                "Done pinning"
            } else {
                "Manage pins"
            }
            .into(),
            Some(pin_mode),
            Action::PinMode,
        ))
        .child(if actionable_revision.is_some() {
            button(
                "overview-new".into(),
                "New Chat".into(),
                None,
                Action::Intent(Intent::NewChat),
            )
        } else {
            gpui_view::disabled_button("overview-new".into(), "New Chat", "New Chat".into())
        })
        .child(button(
            "overview-workspaces".into(),
            "Open Workspaces".into(),
            None,
            Action::Intent(Intent::Show(Page::Workspaces)),
        ));
    let mut empty = true;
    for row in items
        .into_iter()
        .filter(|row| session_filter == 0 || view::session_status(row) == labels[session_filter])
    {
        empty = false;
        let label = if pin_mode {
            view::pin_label(row)
        } else {
            view::safe_text(&row.title)
        };
        let row_button = if let Some(revision) = actionable_revision {
            let intent = if pin_mode {
                view::pin_intent(revision, row)
            } else {
                Intent::SelectSession {
                    revision,
                    session_id: row.id.clone(),
                }
            };
            button(
                format!("overview-session-{}", row.id),
                label,
                pin_mode.then_some(row.pinned),
                Action::Intent(intent),
            )
        } else {
            gpui_view::disabled_button(
                format!("overview-session-{}", row.id),
                &label,
                label.clone(),
            )
        };
        let row_header = div()
            .flex()
            .items_center()
            .gap_2()
            .child(row_button)
            .when(row.origin.as_deref() == Some("dots-executor"), |header| {
                header.child(gpui_view::dots_origin_badge(&row.id, palette))
            });
        panel = panel.child(row_header).child(format!(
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
        panel = panel.child(if let Some(revision) = actionable_revision {
            button(
                "overview-more".into(),
                "Load more Sessions".into(),
                None,
                Action::Intent(Intent::MoreSessions {
                    revision,
                    cursor: cursor.clone(),
                }),
            )
        } else {
            gpui_view::disabled_button(
                "overview-more".into(),
                "Load more Sessions",
                "Load more Sessions".into(),
            )
        });
    }
    panel
}

fn settings_primary_card(
    id: &'static str,
    label: &'static str,
    body: Div,
    palette: presentation::ShellPalette,
    wide: bool,
) -> gpui::Stateful<Div> {
    div()
        .id(id)
        .scene_probe(id)
        .role(Role::Group)
        .aria_label(label)
        .min_w_0()
        .when(wide, |card| card.flex_1())
        .when(!wide, |card| card.w_full())
        .p_5()
        .rounded_lg()
        .border_1()
        .border_color(rgb(palette.subtle))
        .bg(rgb(palette.raised))
        .child(body)
}

fn desktop_update_panel(
    updates: &ui::DesktopUpdates,
    phase: &ui::ConnectionPhase,
    (relaunch_blocked, relaunch_attempted): (bool, bool),
    focus: &FocusHandle,
    sender: Sender<Action>,
) -> Div {
    let checking = updates.checking;
    let blocked = checking || updates.installing || updates.installed.is_some();
    let check = sender.clone();
    let mut panel = column()
        .gap_1()
        .child(title("Updates"))
        .child(format!(
            "Current Desktop version {}",
            crate::application::APP_VERSION
        ))
        .child(
            gpui_view::action_button(
                "check-for-desktop-updates".into(),
                "Check for updates".into(),
                "Check for updates".into(),
                None,
                Rc::new(move || {
                    if !blocked {
                        let _ = check.try_send(Action::Intent(Intent::CheckForUpdates));
                    }
                }),
            )
            .track_focus(focus)
            .when(blocked, |button| {
                button
                    .opacity(0.6)
                    .aria_description("Unavailable during an update")
            }),
        );
    if let Some(release) = &updates.latest {
        let status = if release.available {
            format!("Update available · v{}", release.version)
        } else {
            format!(
                "No newer Desktop release reported · v{} is latest",
                release.version
            )
        };
        panel = panel.child(
            div()
                .id("desktop-update-result")
                .debug_selector(|| "desktop-update-result".into())
                .role(Role::Status)
                .child(status),
        );
        if updates.installed.is_some() {
            let detail = if relaunch_blocked {
                "Finish or stash unsaved work before restarting."
            } else if relaunch_attempted {
                "Restarting Desktop. If it stays open, quit and reopen to finish."
            } else {
                "Restart Desktop to finish."
            };
            panel = panel.child(
                div()
                    .id("desktop-update-installed")
                    .role(Role::Status)
                    .child(format!("Installed v{}. {detail}", release.version)),
            );
            if !relaunch_blocked && !relaunch_attempted {
                let restart = sender.clone();
                panel = panel.child(gpui_view::action_button(
                    "finish-desktop-update".into(),
                    "Restart Desktop".into(),
                    "Restart Desktop".into(),
                    None,
                    Rc::new(move || {
                        let _ = restart.try_send(Action::FinishDesktopUpdate);
                    }),
                ));
            }
        } else if updates.installing {
            panel = panel.child(
                div()
                    .id("desktop-update-installing")
                    .role(Role::Status)
                    .child("Validating and installing the signed update…"),
            );
        } else if let Some(reason) = updates.install_blocker(phase) {
            panel = panel.child(reason);
        } else if release.available && !checking && relaunch_blocked {
            panel = panel.child("Finish or stash unsaved work before installing the update.");
        } else if release.available && !checking {
            let install = sender.clone();
            let version = release.version.clone();
            panel = panel.child(gpui_view::action_button(
                "install-desktop-update".into(),
                "Install update".into(),
                "Install update".into(),
                None,
                Rc::new(move || {
                    let _ = install.try_send(Action::Intent(Intent::InstallDesktopUpdate(
                        version.clone(),
                    )));
                }),
            ));
        }
        if !release.notes.is_empty() {
            panel = panel.child(view::safe_text(&release.notes));
        }
        panel = panel.child(gpui_view::action_button(
            "desktop-release-page".into(),
            "Release notes".into(),
            "Release notes".into(),
            None,
            Rc::new(move || {
                let _ = sender.try_send(Action::OpenDesktopRelease);
            }),
        ));
    } else if !checking && updates.error.is_none() {
        panel = panel.child("Not checked yet");
    }
    if checking {
        panel = panel.child(
            div()
                .id("desktop-update-checking")
                .role(Role::Status)
                .child("Checking for updates…"),
        );
    }
    if let Some(error) = &updates.error {
        panel = panel.child(
            div()
                .id("desktop-update-error")
                .debug_selector(|| "desktop-update-error".into())
                .role(Role::Alert)
                .child(view::safe_text(error)),
        );
    }
    panel
}

fn session_display_choices(appearance: presentation::Presentation, sender: Sender<Action>) -> Div {
    use presentation::{CompanionLaunch, Grouping};
    let mut panel = column().child(title("Session display"));
    for (name, options) in [
        (
            "Large pastes",
            [
                (
                    "paste-compact",
                    "Compact placeholder",
                    PresentationChange::CompactPaste(true),
                ),
                (
                    "paste-full",
                    "Full text",
                    PresentationChange::CompactPaste(false),
                ),
            ],
        ),
        (
            "Reasoning",
            [
                (
                    "reasoning-expanded",
                    "Expanded",
                    PresentationChange::Thinking(true),
                ),
                (
                    "reasoning-collapsed",
                    "Collapsed",
                    PresentationChange::Thinking(false),
                ),
            ],
        ),
        (
            "Tool calls",
            [
                (
                    "tool-calls-grouped",
                    "Group consecutive calls",
                    PresentationChange::Grouping(Grouping::Auto),
                ),
                (
                    "tool-calls-separate",
                    "Show each call separately",
                    PresentationChange::Grouping(Grouping::Separate),
                ),
            ],
        ),
        (
            "Session companion at launch",
            [
                (
                    "companion-launch-docked",
                    "Open when the window is wide enough to dock it",
                    PresentationChange::CompanionLaunch(CompanionLaunch::Auto),
                ),
                (
                    "companion-launch-closed",
                    "Closed",
                    PresentationChange::CompanionLaunch(CompanionLaunch::Hide),
                ),
            ],
        ),
    ] {
        let mut choices = div()
            .id(name)
            .role(Role::RadioGroup)
            .aria_label(name)
            .flex()
            .flex_wrap()
            .gap_1();
        for (id, label, change) in options {
            let sender = sender.clone();
            choices = choices.child(
                gpui_view::action_button(
                    id.into(),
                    label.into(),
                    label.into(),
                    Some(change.apply(appearance) == appearance),
                    Rc::new(move || {
                        let _ = sender.try_send(Action::Presentation(change));
                    }),
                )
                .role(Role::RadioButton)
                .max_w_full(),
            );
        }
        panel = panel.child(title(name)).child(choices);
    }
    panel
}

pub(super) struct AppearanceDialog {
    opener: Option<FocusHandle>,
    themes: [FocusHandle; palette::THEMES.len()],
    close: FocusHandle,
    motion: FocusHandle,
    scroll: ScrollHandle,
    targets: AppearanceTargets,
    swipe_start: Rc<std::cell::Cell<Option<gpui::Point<gpui::Pixels>>>>,
    animate_open: bool,
    pub(super) closing: bool,
    resting_height: Rc<std::cell::Cell<Option<gpui::Pixels>>>,
}

const APPEARANCE_WIDTH: f32 = 560.;
const APPEARANCE_EXIT: Duration = Duration::from_millis(140);
const APPEARANCE_SCROLL_TARGETS: usize = palette::THEMES.len() + 1;
type AppearanceTargets =
    Rc<RefCell<[Option<gpui::Bounds<gpui::Pixels>>; APPEARANCE_SCROLL_TARGETS]>>;

fn reveal_appearance_target(
    scroll: &ScrollHandle,
    targets: &AppearanceTargets,
    index: usize,
) -> bool {
    let Some(target) = targets.borrow()[index] else {
        return false;
    };
    let viewport = scroll.bounds();
    let delta = if target.top() < viewport.top() {
        viewport.top() - target.top()
    } else if target.bottom() > viewport.bottom() {
        viewport.bottom() - target.bottom()
    } else {
        return true;
    };
    let mut offset = scroll.offset();
    offset.y += delta;
    scroll.set_offset(offset);
    true
}

fn appearance_target_probe(targets: AppearanceTargets, index: usize) -> impl IntoElement {
    gpui::canvas(
        move |bounds, _, _| targets.borrow_mut()[index] = Some(bounds),
        |_, _, _, _| {},
    )
    .absolute()
    .inset_0()
}

impl AppearanceDialog {
    fn open(
        opener: Option<FocusHandle>,
        appearance: presentation::Presentation,
        window: &mut Window,
        cx: &mut App,
    ) -> Self {
        let dialog = Self {
            opener,
            themes: std::array::from_fn(|_| cx.focus_handle().tab_stop(true)),
            close: cx.focus_handle().tab_stop(true),
            motion: cx.focus_handle().tab_stop(true),
            scroll: ScrollHandle::new(),
            targets: Default::default(),
            swipe_start: Default::default(),
            animate_open: appearance.animations && !cx.reduce_motion(),
            closing: false,
            resting_height: Default::default(),
        };
        let selected = palette::THEMES
            .iter()
            .position(|(id, _, _)| *id == appearance.theme)
            .unwrap_or(0);
        window.focus(&dialog.themes[selected], cx);
        let scroll = dialog.scroll.clone();
        let targets = dialog.targets.clone();
        let focused = dialog.themes[selected].clone();
        window.on_next_frame(move |window, _| {
            if focused.is_focused(window) && !reveal_appearance_target(&scroll, &targets, selected)
            {
                window.on_next_frame(move |window, _| {
                    if focused.is_focused(window) {
                        reveal_appearance_target(&scroll, &targets, selected);
                    }
                });
            }
        });
        dialog
    }

    fn restore_focus(self, fallback: &FocusHandle, window: &mut Window, cx: &mut App) {
        window.focus(self.opener.as_ref().unwrap_or(fallback), cx);
    }
}

impl Desktop {
    pub(super) fn open_appearance(
        &mut self,
        opener: Option<FocusHandle>,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.appearance_dialog = Some(AppearanceDialog::open(opener, self.appearance, window, cx));
    }

    pub(super) fn close_appearance(&mut self, window: &mut Window, cx: &mut Context<Root>) {
        let Some(dialog) = &mut self.appearance_dialog else {
            return;
        };
        if dialog.closing {
            return;
        }
        if !self.appearance.animations || cx.reduce_motion() {
            self.finish_appearance_close(window, cx);
            return;
        }
        dialog.closing = true;
        cx.spawn_in(window, async move |root, cx| {
            cx.background_executor().timer(APPEARANCE_EXIT).await;
            let _ = root.update_in(cx, |root, window, cx| {
                if let Some(desktop) = &mut root.0 {
                    desktop.finish_appearance_close(window, cx);
                    desktop.update_inputs();
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn finish_appearance_close(&mut self, window: &mut Window, cx: &mut App) {
        if let Some(dialog) = self.appearance_dialog.take() {
            dialog.restore_focus(&self.focus, window, cx);
        }
    }
}

fn appearance_motion_frame<E: gpui::Styled + gpui::ParentElement>(
    modal: E,
    resting_height: &Rc<std::cell::Cell<Option<gpui::Pixels>>>,
    progress: f32,
    exiting: bool,
) -> E {
    let motion = presentation::appearance_motion(progress, exiting);
    let modal = modal
        .w(px(APPEARANCE_WIDTH * motion.scale))
        .max_w(gpui::relative(motion.scale))
        .top(px(motion.offset_y))
        .opacity(motion.opacity);
    // GPUI lays out the animated frame and its hitboxes together. Measure intrinsic
    // height on the first frame and at rest, rather than sampling a contracted frame.
    if motion.scale < 1.
        && let Some(height) = resting_height.get()
    {
        modal
            .h(height * motion.scale)
            .max_h(gpui::relative(motion.scale))
    } else {
        let resting_height = resting_height.clone();
        modal.child(
            gpui::canvas(
                move |bounds, _, _| resting_height.set(Some(bounds.size.height)),
                |_, (), _, _| {},
            )
            .absolute()
            .inset_0(),
        )
    }
}

pub(super) fn appearance_panel(
    dialog: &AppearanceDialog,
    appearance: presentation::Presentation,
    system_dark: bool,
    notice: Option<&str>,
    sender: Sender<Action>,
) -> Div {
    use gpui::AnimationExt as _;
    let colors = presentation::shell_palette(appearance.theme, system_dark);
    let dark = presentation::resolve_theme(appearance.theme, system_dark).0
        == presentation::Appearance::Dark;
    let (near_opacity, far_opacity) = if dark { (0.35, 0.5) } else { (0.08, 0.12) };
    let elevation = vec![
        gpui::BoxShadow::new(px(0.), px(1.), gpui::black().opacity(near_opacity))
            .blur_radius(px(2.)),
        gpui::BoxShadow::new(px(0.), px(12.), gpui::black().opacity(far_opacity))
            .blur_radius(px(32.))
            .spread_radius(px(-8.)),
    ];
    let keyboard = sender.clone();
    let backdrop = sender.clone();
    let scroll = dialog.scroll.clone();
    let targets = dialog.targets.clone();
    let focus_order: Vec<_> = std::iter::once(&dialog.close)
        .chain(&dialog.themes)
        .chain(std::iter::once(&dialog.motion))
        .cloned()
        .collect();
    let selected = gpui_view::action_button(
        "appearance-animations".into(),
        if appearance.animations {
            "Animations on"
        } else {
            "Animations off"
        }
        .into(),
        "Animations".into(),
        Some(appearance.animations),
        Rc::new({
            let sender = sender.clone();
            move || {
                let _ = sender.try_send(Action::Presentation(PresentationChange::Animations(
                    !appearance.animations,
                )));
            }
        }),
    )
    .debug_selector(|| "appearance-animations".into())
    .track_focus(&dialog.motion)
    .relative()
    .child(appearance_target_probe(
        dialog.targets.clone(),
        APPEARANCE_SCROLL_TARGETS - 1,
    ));
    let close = gpui_view::action_button(
        "appearance-close".into(),
        "Close".into(),
        "Close Appearance".into(),
        None,
        Rc::new({
            let sender = sender.clone();
            move || {
                let _ = sender.try_send(Action::CloseAppearance);
            }
        }),
    )
    .debug_selector(|| "appearance-close".into())
    .track_focus(&dialog.close);
    let swipe_sender = sender.clone();
    let swipe_start = dialog.swipe_start.clone();
    let swipe_title = div()
        .debug_selector(|| "appearance-swipe-title".into())
        .relative()
        .flex()
        .flex_1()
        .min_w_0()
        .h_full()
        .items_center()
        .child(title("Appearance"))
        .when(!dialog.closing, |element| {
            element.child(
                gpui::canvas(
                    |_, _, _| {},
                    move |bounds, (), window, _| {
                        window.on_mouse_event(
                            move |event: &gpui::TouchDragEvent, phase, window, _| {
                                if phase != gpui::DispatchPhase::Bubble {
                                    return;
                                }
                                match event.phase {
                                    gpui::TouchPhase::Started => {
                                        if !window.default_prevented()
                                            && bounds.contains(&event.start_position)
                                        {
                                            swipe_start.set(Some(event.start_position));
                                            window.prevent_default();
                                        }
                                    }
                                    gpui::TouchPhase::Ended => {
                                        if let Some(start) = swipe_start
                                            .take()
                                            .filter(|start| *start == event.start_position)
                                        {
                                            let delta = event.position - start;
                                            if presentation::appearance_swipe_dismisses(
                                                delta.x.into(),
                                                delta.y.into(),
                                            ) {
                                                let _ =
                                                    swipe_sender.try_send(Action::CloseAppearance);
                                            }
                                        }
                                    }
                                    gpui::TouchPhase::Cancelled => swipe_start.set(None),
                                    gpui::TouchPhase::Moved => {}
                                }
                            },
                        );
                    },
                )
                .absolute()
                .inset_0(),
            )
        });
    let modal = column()
        .id("appearance-dialog")
        .gap_0()
        .relative()
        .occlude()
        .debug_selector(|| "appearance-dialog".into())
        .role(Role::Dialog)
        .aria_label("Appearance")
        .max_h_full()
        .min_h_0()
        .rounded_lg()
        .overflow_hidden()
        .border_1()
        .border_color(rgb(colors.subtle))
        .bg(rgb(colors.raised))
        .shadow(elevation)
        .on_key_down(move |event, window, cx| {
            let modifiers = event.keystroke.modifiers;
            if modifiers.alt || modifiers.control || modifiers.platform {
                return;
            }
            match event.keystroke.key.as_str() {
                "escape" if !modifiers.shift => {
                    let _ = keyboard.try_send(Action::CloseAppearance);
                }
                "tab" => {
                    let current = focus_order
                        .iter()
                        .position(|focus| focus.is_focused(window));
                    let next = match (current, modifiers.shift) {
                        (Some(index), true) => (index + focus_order.len() - 1) % focus_order.len(),
                        (Some(index), false) => (index + 1) % focus_order.len(),
                        (None, true) => focus_order.len() - 1,
                        (None, false) => 0,
                    };
                    window.focus(&focus_order[next], cx);
                    if let Some(index) = next.checked_sub(1) {
                        reveal_appearance_target(&scroll, &targets, index);
                    }
                }
                _ => return,
            }
            cx.stop_propagation();
        })
        .child(
            div()
                .scene_probe("appearance-heading")
                .debug_selector(|| "appearance-heading".into())
                .flex_none()
                .flex()
                .h(px(40.))
                .px_4()
                .border_b_1()
                .border_color(rgb(colors.divider))
                .justify_between()
                .items_center()
                .child(swipe_title)
                .child(close),
        )
        .child(
            div()
                .id("appearance-themes")
                .debug_selector(|| "appearance-themes".into())
                .flex_1()
                .min_h_0()
                .min_w_0()
                .overflow_y_scroll()
                .track_scroll(&dialog.scroll)
                .child(
                    column()
                        .p_4()
                        .gap_3()
                        .child(color_scheme_choices(
                            appearance.theme,
                            sender,
                            &dialog.themes,
                            Some(&dialog.targets),
                        ))
                        .when_some(notice, |body, notice| {
                            body.child(
                                div()
                                    .id("appearance-notice")
                                    .role(Role::Alert)
                                    .child(view::safe_text(notice)),
                            )
                        })
                        .child(selected),
                ),
        );
    let resting_height = dialog.resting_height.clone();
    let motion_frame = move |modal, progress, exiting| {
        appearance_motion_frame(modal, &resting_height, progress, exiting)
    };
    let modal = if dialog.closing {
        modal
            .with_animation(
                "appearance-exit",
                gpui::Animation::new(APPEARANCE_EXIT)
                    .with_easing(|time| presentation::appearance_easing(time, true)),
                move |modal, progress| motion_frame(modal, progress, true),
            )
            .into_any_element()
    } else if dialog.animate_open && appearance.animations {
        modal
            .with_animation(
                "appearance-enter",
                gpui::Animation::new(Duration::from_millis(220))
                    .with_easing(|time| presentation::appearance_easing(time, false)),
                move |modal, progress| motion_frame(modal, progress, false),
            )
            .into_any_element()
    } else {
        motion_frame(modal, 1., false).into_any_element()
    };
    let backdrop = div()
        .id("appearance-backdrop")
        .debug_selector(|| "appearance-backdrop".into())
        .absolute()
        .inset_0()
        .occlude()
        .bg(gpui::rgba((colors.terminal << 8) | 140))
        .on_click(move |_, _, _| {
            let _ = backdrop.try_send(Action::CloseAppearance);
        });
    let backdrop = if dialog.closing {
        backdrop
            .with_animation(
                "appearance-backdrop-exit",
                gpui::Animation::new(APPEARANCE_EXIT)
                    .with_easing(|time| presentation::appearance_easing(time, true)),
                |backdrop, progress| backdrop.opacity(1. - progress),
            )
            .into_any_element()
    } else {
        backdrop.into_any_element()
    };
    div()
        .relative()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .p_6()
        .text_color(rgb(colors.ink))
        .child(backdrop)
        .child(modal)
}

fn color_scheme_choices(
    selected: &str,
    sender: Sender<Action>,
    focus: &[FocusHandle; palette::THEMES.len()],
    targets: Option<&AppearanceTargets>,
) -> Div {
    let mut choices = div().flex().flex_wrap().gap_2();
    for (index, ((theme, name, description), focus)) in
        palette::THEMES.into_iter().zip(focus).enumerate()
    {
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
                    let _ = sender.try_send(Action::Presentation(PresentationChange::Theme(theme)));
                }),
            )
            .debug_selector(|| format!("color-scheme-{theme}"))
            .track_focus(focus)
            .relative()
            .when_some(targets, |button, targets| {
                button.child(appearance_target_probe(targets.clone(), index))
            })
            .w(px(220.))
            .max_w_full(),
        );
    }
    div().flex().flex_col().gap_1().child("Color scheme").child(
        choices
            .id("appearance-schemes")
            .role(Role::Group)
            .aria_label("Desktop theme"),
    )
}

fn plugins_panel(inventory: management::PluginInventory<'_>) -> Div {
    let mut panel = column().p_3().child(title("Plugins"));
    if let Some(message) = inventory.message() {
        let role = if inventory == management::PluginInventory::Failed {
            Role::Alert
        } else {
            Role::Status
        };
        let probe = match inventory {
            management::PluginInventory::Missing => "plugin-inventory-missing",
            management::PluginInventory::Empty => "plugin-inventory-empty",
            management::PluginInventory::Failed => "plugin-inventory-failed",
            management::PluginInventory::Loaded(_) => {
                unreachable!("reported inventory has no message")
            }
        };
        panel = panel.child(
            div()
                .id("plugin-inventory-status")
                .scene_probe(probe)
                .debug_selector(|| "plugin-inventory-status".into())
                .role(role)
                .child(message),
        );
    } else if let management::PluginInventory::Loaded(ids) = inventory {
        for (index, id) in ids.into_iter().enumerate() {
            panel = panel.child(
                column()
                    .gap_1()
                    .p_2()
                    .scene_probe(&format!("plugin-inventory-row-{index}"))
                    .debug_selector(move || format!("plugin-inventory-row-{index}"))
                    .child(title("Id"))
                    .child(view::safe_text(id)),
            );
        }
    }
    panel.child(
        div()
            .id("plugin-inventory-note")
            .child(management::PLUGINS_NOTE),
    )
}

#[cfg(test)]
mod plugins_tests {
    use super::*;

    #[gpui::test]
    fn plugin_panel_draws_ordered_rows_and_replaces_them_with_status(
        cx: &mut gpui::TestAppContext,
    ) {
        struct Fixture(management::PluginInventory<'static>);
        impl Render for Fixture {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                use management::PluginInventory::{Empty, Failed, Loaded, Missing};
                plugins_panel(match &self.0 {
                    Loaded(ids) => Loaded(ids.clone()),
                    Empty => Empty,
                    Missing => Missing,
                    Failed => Failed,
                })
            }
        }
        let (fixture, cx) = cx.add_window_view(|_, _| {
            Fixture(management::PluginInventory::Loaded(vec![
                "synthetic-z",
                "synthetic-a",
            ]))
        });
        cx.simulate_resize(size(px(360.), px(420.)));
        let first = cx.debug_bounds("plugin-inventory-row-0").unwrap();
        let second = cx.debug_bounds("plugin-inventory-row-1").unwrap();
        assert!(first.bottom() <= second.top());
        assert!(cx.debug_bounds("plugin-inventory-status").is_none());

        cx.update(|_, cx| {
            fixture.update(cx, |panel, cx| {
                panel.0 = management::PluginInventory::Empty;
                cx.notify();
            });
        });
        assert!(cx.debug_bounds("plugin-inventory-row-0").is_none());
        assert!(cx.debug_bounds("plugin-inventory-status").is_some());
    }
}

#[cfg(test)]
mod appearance_tests {
    use super::*;

    #[gpui::test]
    fn desktop_update_control_keeps_focus_and_prior_result_through_failure_and_retry(
        cx: &mut gpui::TestAppContext,
    ) {
        struct Fixture {
            updates: ui::DesktopUpdates,
            focus: FocusHandle,
            actions: Sender<Action>,
        }
        impl Render for Fixture {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                desktop_update_panel(
                    &self.updates,
                    &ui::ConnectionPhase::Idle,
                    (false, false),
                    &self.focus,
                    self.actions.clone(),
                )
            }
        }

        let (actions, sent) = async_channel::unbounded();
        let (fixture, cx) = cx.add_window_view(move |_, cx| Fixture {
            updates: ui::DesktopUpdates {
                latest: Some(ui::DesktopUpdate {
                    version: "8.0.0".into(),
                    available: true,
                    release_url: "https://example.test/release".into(),
                    notes: "Synthetic release notes".into(),
                    desktop_artifacts_listed: true,
                }),
                ..Default::default()
            },
            focus: cx.focus_handle().tab_stop(true),
            actions,
        });
        cx.update(|window, cx| window.focus_next(cx));
        cx.simulate_keystrokes("enter");
        assert!(matches!(
            sent.try_recv(),
            Ok(Action::Intent(Intent::CheckForUpdates))
        ));
        let busy = cx.debug_bounds("check-for-desktop-updates").unwrap();

        cx.update(|window, cx| {
            fixture.update(cx, |fixture, cx| {
                assert!(fixture.focus.is_focused(window));
                assert!(fixture.updates.start());
                cx.notify();
            })
        });
        assert_eq!(cx.debug_bounds("check-for-desktop-updates").unwrap(), busy);
        assert!(cx.debug_bounds("desktop-update-result").is_some());
        cx.simulate_keystrokes("enter");
        cx.simulate_click(busy.center(), Default::default());
        assert!(sent.try_recv().is_err());

        cx.update(|window, cx| {
            fixture.update(cx, |fixture, cx| {
                assert!(fixture.focus.is_focused(window));
                fixture
                    .updates
                    .finish(Err("Synthetic check failure".into()));
                cx.notify();
            })
        });
        assert!(cx.debug_bounds("desktop-update-error").is_some());
        assert!(cx.debug_bounds("desktop-update-result").is_some());
        cx.simulate_keystrokes("enter");
        assert!(matches!(
            sent.try_recv(),
            Ok(Action::Intent(Intent::CheckForUpdates))
        ));
    }

    #[gpui::test]
    fn session_display_choices_emit_explicit_keyboard_and_pointer_values(
        cx: &mut gpui::TestAppContext,
    ) {
        struct Fixture(Sender<Action>);
        impl Render for Fixture {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                session_display_choices(presentation::Presentation::default(), self.0.clone())
            }
        }

        let (sender, actions) = async_channel::unbounded();
        let (_, cx) = cx.add_window_view(move |_, _| Fixture(sender));
        for expected in [
            PresentationChange::CompactPaste(true),
            PresentationChange::CompactPaste(false),
            PresentationChange::Thinking(true),
        ] {
            cx.update(|window, cx| window.focus_next(cx));
            cx.simulate_keystrokes("enter");
            let Ok(Action::Presentation(change)) = actions.try_recv() else {
                panic!("focused choice did not emit a display change");
            };
            assert_eq!(change, expected);
        }

        for (id, expected) in [
            (
                "tool-calls-separate",
                PresentationChange::Grouping(presentation::Grouping::Separate),
            ),
            (
                "companion-launch-docked",
                PresentationChange::CompanionLaunch(presentation::CompanionLaunch::Auto),
            ),
            (
                "companion-launch-closed",
                PresentationChange::CompanionLaunch(presentation::CompanionLaunch::Hide),
            ),
        ] {
            let bounds = cx.debug_bounds(id).unwrap();
            cx.simulate_click(bounds.center(), Default::default());
            let Ok(Action::Presentation(change)) = actions.try_recv() else {
                panic!("choice did not emit a display change: {id}");
            };
            assert_eq!(change, expected);
        }
    }

    #[gpui::test]
    fn settings_color_scheme_choices_activate_from_keyboard_and_pointer(
        cx: &mut gpui::TestAppContext,
    ) {
        struct Appearance {
            sender: Sender<Action>,
            focus: [FocusHandle; palette::THEMES.len()],
        }

        impl Render for Appearance {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                color_scheme_choices("system", self.sender.clone(), &self.focus, None)
            }
        }

        let (sender, actions) = async_channel::unbounded();
        let (_, cx) = cx.add_window_view(move |_, cx| Appearance {
            sender,
            focus: std::array::from_fn(|_| cx.focus_handle().tab_stop(true)),
        });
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

    #[gpui::test]
    fn appearance_escape_returns_focus_to_the_remounted_opener(cx: &mut gpui::TestAppContext) {
        struct Fixture {
            opener: FocusHandle,
            fallback: FocusHandle,
            dialog: Option<AppearanceDialog>,
            actions: Sender<Action>,
        }

        impl Render for Fixture {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                if let Some(dialog) = &self.dialog {
                    appearance_panel(
                        dialog,
                        presentation::Presentation::default(),
                        false,
                        None,
                        self.actions.clone(),
                    )
                    .into_any_element()
                } else {
                    let actions = self.actions.clone();
                    gpui_view::action_button(
                        "appearance-focus-opener".into(),
                        "Open Appearance".into(),
                        "Open Appearance".into(),
                        None,
                        Rc::new(move || {
                            let _ = actions.try_send(Action::OpenAppearance);
                        }),
                    )
                    .track_focus(&self.opener)
                    .into_any_element()
                }
            }
        }

        let (actions, sent) = async_channel::unbounded();
        let (fixture, cx) = cx.add_window_view(move |_, cx| Fixture {
            opener: cx.focus_handle().tab_stop(true),
            fallback: cx.focus_handle(),
            dialog: None,
            actions,
        });
        cx.update(|window, cx| window.focus_next(cx));
        cx.simulate_keystrokes("enter");
        assert!(matches!(sent.try_recv(), Ok(Action::OpenAppearance)));
        cx.update(|window, cx| {
            fixture.update(cx, |fixture, cx| {
                fixture.dialog = Some(AppearanceDialog::open(
                    Some(fixture.opener.clone()),
                    presentation::Presentation {
                        animations: false,
                        ..Default::default()
                    },
                    window,
                    cx,
                ));
                cx.notify();
            });
        });
        cx.simulate_keystrokes("alt-escape ctrl-escape shift-escape cmd-escape");
        assert!(sent.try_recv().is_err());
        cx.simulate_keystrokes("escape");
        assert!(matches!(sent.try_recv(), Ok(Action::CloseAppearance)));
        cx.update(|window, cx| {
            fixture.update(cx, |fixture, cx| {
                fixture
                    .dialog
                    .take()
                    .unwrap()
                    .restore_focus(&fixture.fallback, window, cx);
                cx.notify();
            });
        });
        cx.simulate_keystrokes("enter");
        assert!(matches!(sent.try_recv(), Ok(Action::OpenAppearance)));
    }

    #[gpui::test]
    fn appearance_motion_shrinks_the_centered_frame(cx: &mut gpui::TestAppContext) {
        struct Fixture;
        impl Render for Fixture {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let modal = div()
                    .relative()
                    .h(px(400.))
                    .debug_selector(|| "motion-card".into());
                let height = Rc::new(std::cell::Cell::new(Some(px(400.))));
                div()
                    .size_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(appearance_motion_frame(modal, &height, 0., false))
            }
        }
        let (_, cx) = cx.add_window_view(|_, _| Fixture);
        cx.simulate_resize(gpui::size(px(1000.), px(600.)));
        let frame = cx.debug_bounds("motion-card").unwrap();
        assert!((f32::from(frame.size.width) - 551.6).abs() <= 1.);
        assert!((f32::from(frame.size.height) - 394.).abs() <= 1.);
        assert!((f32::from(frame.center().x) - 500.).abs() <= 1.);
        assert!((f32::from(frame.center().y) - 308.).abs() <= 1.);
    }

    #[gpui::test]
    fn appearance_dialog_bounds_and_keyboard_commands(cx: &mut gpui::TestAppContext) {
        struct Fixture {
            dialog: AppearanceDialog,
            appearance: presentation::Presentation,
            actions: Sender<Action>,
        }

        impl Render for Fixture {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                appearance_panel(
                    &self.dialog,
                    self.appearance,
                    false,
                    None,
                    self.actions.clone(),
                )
            }
        }

        let (actions, sent) = async_channel::unbounded();
        let (fixture, cx) = cx.add_window_view(move |_, cx| Fixture {
            dialog: AppearanceDialog {
                opener: None,
                themes: std::array::from_fn(|_| cx.focus_handle().tab_stop(true)),
                close: cx.focus_handle().tab_stop(true),
                motion: cx.focus_handle().tab_stop(true),
                scroll: ScrollHandle::new(),
                targets: Default::default(),
                swipe_start: Default::default(),
                animate_open: false,
                closing: false,
                resting_height: Default::default(),
            },
            appearance: presentation::Presentation {
                theme: "light",
                ..Default::default()
            },
            actions,
        });
        cx.simulate_resize(gpui::size(px(1000.), px(600.)));
        assert_eq!(
            cx.debug_bounds("appearance-dialog").unwrap().size.width,
            px(560.)
        );
        assert_eq!(
            cx.debug_bounds("appearance-heading").unwrap().size.height,
            px(40.)
        );
        cx.update(|window, cx| {
            fixture.update(cx, |fixture, cx| {
                window.focus(&fixture.dialog.themes[1], cx)
            });
        });
        cx.simulate_keystrokes("right alt-right ctrl-right shift-right cmd-right");
        assert!(sent.try_recv().is_err());
        cx.simulate_keystrokes("tab enter");
        assert!(matches!(
            sent.try_recv(),
            Ok(Action::Presentation(PresentationChange::Theme("dark")))
        ));
        cx.simulate_keystrokes("escape");
        assert!(matches!(sent.try_recv(), Ok(Action::CloseAppearance)));
        cx.update(|window, cx| {
            fixture.update(cx, |fixture, cx| window.focus(&fixture.dialog.close, cx))
        });
        cx.simulate_keystrokes("shift-tab");
        let body = cx.debug_bounds("appearance-themes").unwrap();
        let motion_center = cx.debug_bounds("appearance-animations").unwrap().center();
        assert!(motion_center.y >= body.top() && motion_center.y < body.bottom());
        cx.simulate_keystrokes("shift-tab");
        assert_eq!(palette::THEMES.last().unwrap().0, "high-contrast-dark");
        let theme_center = cx
            .debug_bounds("color-scheme-high-contrast-dark")
            .unwrap()
            .center();
        assert!(theme_center.y >= body.top() && theme_center.y < body.bottom());
        cx.update(|_, cx| {
            fixture.update(cx, |fixture, cx| {
                fixture.dialog.scroll.scroll_to_bottom();
                cx.notify();
            })
        });
        let motion = cx.debug_bounds("appearance-animations").unwrap();
        let body = cx.debug_bounds("appearance-themes").unwrap();
        assert!(motion.center().y >= body.top() && motion.center().y < body.bottom());
        cx.simulate_click(motion.center(), Default::default());
        assert!(matches!(
            sent.try_recv(),
            Ok(Action::Presentation(PresentationChange::Animations(false)))
        ));
        let close = cx.debug_bounds("appearance-close").unwrap();
        cx.simulate_click(close.center(), Default::default());
        assert!(matches!(sent.try_recv(), Ok(Action::CloseAppearance)));
        let swipe = cx.debug_bounds("appearance-swipe-title").unwrap().center();
        cx.update(|window, cx| {
            use gpui::InputEvent as _;
            let mut dispatch = |id, phase, position| {
                window.dispatch_event(
                    gpui::TouchEvent {
                        id: gpui::TouchId(id),
                        phase,
                        position,
                        ..Default::default()
                    }
                    .to_platform_input(),
                    cx,
                );
            };
            let below = gpui::point(swipe.x, swipe.y + px(80.));
            dispatch(1, gpui::TouchPhase::Started, swipe);
            dispatch(1, gpui::TouchPhase::Moved, below);
            dispatch(1, gpui::TouchPhase::Cancelled, below);
            assert!(sent.try_recv().is_err());
            let diagonal = gpui::point(swipe.x + px(45.), below.y);
            dispatch(2, gpui::TouchPhase::Started, swipe);
            dispatch(2, gpui::TouchPhase::Moved, diagonal);
            dispatch(2, gpui::TouchPhase::Ended, diagonal);
            assert!(sent.try_recv().is_err());
            dispatch(3, gpui::TouchPhase::Started, swipe);
            dispatch(3, gpui::TouchPhase::Moved, below);
            dispatch(3, gpui::TouchPhase::Ended, below);
        });
        assert!(matches!(sent.try_recv(), Ok(Action::CloseAppearance)));

        let backdrop = cx.debug_bounds("appearance-backdrop").unwrap();
        assert_eq!(backdrop.size, gpui::size(px(1000.), px(600.)));
        cx.simulate_click(gpui::point(px(12.), px(12.)), Default::default());
        assert!(matches!(sent.try_recv(), Ok(Action::CloseAppearance)));
        assert!(sent.try_recv().is_err());
    }

    #[gpui::test]
    fn sessions_panel_renders_dots_badge_for_executor_and_excludes_unattributed(
        cx: &mut gpui::TestAppContext,
    ) {
        struct Fixture {
            state: State,
            sender: Sender<Action>,
        }

        impl Render for Fixture {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                sessions_panel_view(
                    &self.state,
                    0,
                    false,
                    &self.sender,
                    presentation::shell_palette("dark", true),
                )
            }
        }

        let mut state = State::default();
        state.connection.phase = ui::ConnectionPhase::Ready {
            revision: 5,
            version: "test".into(),
            pid: 1,
        };
        state.sessions = ui::Read::Ready(ui::AtRevision {
            revision: 5,
            value: ui::SessionPage {
                items: vec![
                    ui::SessionRow {
                        id: "ses_exec".into(),
                        title: "Thread".into(),
                        directory: Some("/work/alpha".into()),
                        parent_id: None,
                        origin: Some("dots-executor".into()),
                        activity: 30,
                        archived: false,
                        pinned: false,
                        ordinary: true,
                        status_known: true,
                        running: false,
                        waiting: false,
                    },
                    ui::SessionRow {
                        id: "ses_plain".into(),
                        title: "Dots · unattributed".into(),
                        directory: Some("/work/alpha".into()),
                        parent_id: None,
                        origin: None,
                        activity: 20,
                        archived: false,
                        pinned: false,
                        ordinary: true,
                        status_known: true,
                        running: false,
                        waiting: false,
                    },
                    ui::SessionRow {
                        id: "ses_unattr".into(),
                        title: "Hidden".into(),
                        directory: Some("/work/alpha".into()),
                        parent_id: None,
                        origin: Some("dots-unattributed".into()),
                        activity: 10,
                        archived: false,
                        pinned: false,
                        ordinary: true,
                        status_known: true,
                        running: false,
                        waiting: false,
                    },
                ],
                next: None,
            },
        });
        let (sender, _rx) = async_channel::unbounded();
        let (_, cx) = cx.add_window_view(move |_, _| Fixture { state, sender });
        assert!(cx.debug_bounds("overview-session-ses_exec").is_some());
        assert!(cx.debug_bounds("dots-origin-ses_exec").is_some());
        assert!(cx.debug_bounds("overview-session-ses_plain").is_some());
        assert!(cx.debug_bounds("dots-origin-ses_plain").is_none());
        assert!(cx.debug_bounds("overview-session-ses_unattr").is_none());
        assert!(cx.debug_bounds("dots-origin-ses_unattr").is_none());
        assert!(cx.debug_bounds("overview-dot-threads-group").is_none());
    }

    #[gpui::test]
    fn session_rail_and_panel_omit_cloud_dot_threads_while_dedicated_dot_threads_views_group_filter_pin_and_archive(
        cx: &mut gpui::TestAppContext,
    ) {
        use std::cell::RefCell;

        struct SessionRailFixture {
            state: State,
            actions: Rc<RefCell<Vec<Intent>>>,
        }

        impl Render for SessionRailFixture {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let actions = self.actions.clone();
                gpui_view::session_rail(
                    &self.state,
                    false,
                    gpui_view::RailFilter::All,
                    Rc::new(move |intent| actions.borrow_mut().push(intent)),
                    Rc::new(|_| {}),
                    presentation::shell_palette("dark", true),
                )
            }
        }

        struct DotRailFixture {
            state: State,
            actions: Rc<RefCell<Vec<Intent>>>,
        }

        impl Render for DotRailFixture {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let actions = self.actions.clone();
                gpui_view::dot_threads_rail(
                    &self.state,
                    Rc::new(move |intent| actions.borrow_mut().push(intent)),
                    presentation::shell_palette("dark", true),
                )
            }
        }

        struct SessionsOverviewFixture {
            state: State,
            sender: Sender<Action>,
        }

        impl Render for SessionsOverviewFixture {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                sessions_panel_view(
                    &self.state,
                    0,
                    false,
                    &self.sender,
                    presentation::shell_palette("dark", true),
                )
            }
        }

        struct DotOverviewFixture {
            state: State,
            sender: Sender<Action>,
        }

        impl Render for DotOverviewFixture {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                dot_threads_panel_view(
                    &self.state,
                    &self.sender,
                    presentation::shell_palette("dark", true),
                )
            }
        }

        let mut state = State::default();
        state.connection.phase = ui::ConnectionPhase::Ready {
            revision: 7,
            version: "test".into(),
            pid: 1,
        };
        state.sessions = ui::Read::Ready(ui::AtRevision {
            revision: 7,
            value: ui::SessionPage {
                items: vec![ui::SessionRow {
                    id: "ses_exec".into(),
                    title: "Executor Session".into(),
                    directory: Some("/work/alpha".into()),
                    parent_id: None,
                    origin: Some("dots-executor".into()),
                    activity: 30,
                    archived: false,
                    pinned: false,
                    ordinary: true,
                    status_known: true,
                    running: false,
                    waiting: false,
                }],
                next: None,
            },
        });
        state.dot_threads = ui::Read::Ready(ui::AtRevision {
            revision: 7,
            value: vec![
                ui::DotThreadSummary {
                    thread_id: "thr_smoke".into(),
                    kind: "task".into(),
                    name: Some("Fresh V native smoke test".into()),
                    preview: Some("Run smoke check".into()),
                    status: Some("active".into()),
                    updated_at: Some(1796400500),
                },
                ui::DotThreadSummary {
                    thread_id: "thr_renewal".into(),
                    kind: "task".into(),
                    name: Some("Renewal Notice report summary design".into()),
                    preview: None,
                    status: Some("idle".into()),
                    updated_at: Some(1796400400),
                },
                ui::DotThreadSummary {
                    thread_id: "thr_old".into(),
                    kind: "task".into(),
                    name: Some("Archived cleanup".into()),
                    preview: None,
                    status: Some("idle".into()),
                    updated_at: Some(1796400100),
                },
            ],
        });
        state.pinned_dot_threads = vec!["thr_renewal".into()];
        state.archived_dot_threads = vec!["thr_old".into()];

        let session_actions = Rc::new(RefCell::new(Vec::new()));
        let (_, session_rail_cx) = cx.add_window_view({
            let state = state.clone();
            let actions = session_actions.clone();
            move |_, _| SessionRailFixture { state, actions }
        });
        assert!(session_rail_cx.debug_bounds("session-ses_exec").is_some());
        assert!(
            session_rail_cx
                .debug_bounds("dots-origin-ses_exec")
                .is_some()
        );
        assert!(session_rail_cx.debug_bounds("dot-threads-group").is_none());
        assert!(
            session_rail_cx
                .debug_bounds("dot-thread-thr_smoke")
                .is_none()
        );

        let (sessions_sender, _) = async_channel::unbounded();
        let (_, sessions_overview_cx) = cx.add_window_view({
            let state = state.clone();
            move |_, _| SessionsOverviewFixture {
                state,
                sender: sessions_sender,
            }
        });
        assert!(
            sessions_overview_cx
                .debug_bounds("overview-session-ses_exec")
                .is_some()
        );
        assert!(
            sessions_overview_cx
                .debug_bounds("dots-origin-ses_exec")
                .is_some()
        );
        assert!(
            sessions_overview_cx
                .debug_bounds("overview-dot-threads-group")
                .is_none()
        );
        assert!(
            sessions_overview_cx
                .debug_bounds("overview-dot-thread-thr_smoke")
                .is_none()
        );

        let dot_actions = Rc::new(RefCell::new(Vec::new()));
        let (dot_rail_view, dot_rail_cx) = cx.add_window_view({
            let state = state.clone();
            let actions = dot_actions.clone();
            move |_, _| DotRailFixture { state, actions }
        });
        assert!(dot_rail_cx.debug_bounds("dot-threads-rail").is_some());
        let pinned_bounds = dot_rail_cx
            .debug_bounds("dot-threads-section-pinned")
            .expect("pinned section");
        let active_bounds = dot_rail_cx
            .debug_bounds("dot-threads-section-active")
            .expect("active section");
        let archived_bounds = dot_rail_cx
            .debug_bounds("dot-threads-section-archived")
            .expect("archived section");
        assert!(pinned_bounds.origin.y < active_bounds.origin.y);
        assert!(active_bounds.origin.y < archived_bounds.origin.y);
        assert!(dot_rail_cx.debug_bounds("dot-thread-thr_renewal").is_some());
        assert!(dot_rail_cx.debug_bounds("dot-thread-thr_smoke").is_some());
        assert!(dot_rail_cx.debug_bounds("dot-thread-thr_old").is_some());
        assert!(
            dot_rail_cx
                .debug_bounds("dot-thread-badge-thr_smoke")
                .is_some()
        );

        let open_center = dot_rail_cx
            .debug_bounds("dot-thread-thr_smoke")
            .expect("dot thread button bounds")
            .center();
        dot_rail_cx.simulate_click(open_center, gpui::Modifiers::none());
        let pin_center = dot_rail_cx
            .debug_bounds("pin-dot-thread-thr_smoke")
            .expect("pin button bounds")
            .center();
        dot_rail_cx.simulate_click(pin_center, gpui::Modifiers::none());
        let archive_center = dot_rail_cx
            .debug_bounds("archive-dot-thread-thr_smoke")
            .expect("archive button bounds")
            .center();
        dot_rail_cx.simulate_click(archive_center, gpui::Modifiers::none());
        assert_eq!(
            dot_actions.borrow().as_slice(),
            &[
                Intent::OpenDotThread("thr_smoke".into()),
                Intent::PinDotThread {
                    thread_id: "thr_smoke".into(),
                    pinned: true,
                },
                Intent::ArchiveDotThread {
                    thread_id: "thr_smoke".into(),
                    archived: true,
                },
            ]
        );

        dot_rail_cx.update(|window, cx| {
            dot_rail_view.update(cx, |fixture, cx| {
                fixture.state.dot_threads_search = "smoke".into();
                cx.notify();
            });
            window.refresh();
        });
        assert!(dot_rail_cx.debug_bounds("dot-thread-thr_smoke").is_some());
        assert!(dot_rail_cx.debug_bounds("dot-thread-thr_renewal").is_none());
        assert!(dot_rail_cx.debug_bounds("dot-thread-thr_old").is_none());

        let (dot_sender, rx) = async_channel::unbounded();
        let (_, dot_overview_cx) = cx.add_window_view(move |_, _| DotOverviewFixture {
            state,
            sender: dot_sender,
        });
        assert!(
            dot_overview_cx
                .debug_bounds("overview-dot-threads-pinned")
                .is_some()
        );
        assert!(
            dot_overview_cx
                .debug_bounds("overview-dot-threads-active")
                .is_some()
        );
        assert!(
            dot_overview_cx
                .debug_bounds("overview-dot-threads-archived")
                .is_some()
        );
        let overview_center = dot_overview_cx
            .debug_bounds("overview-dot-thread-thr_smoke")
            .expect("overview dot thread button bounds")
            .center();
        dot_overview_cx.simulate_click(overview_center, gpui::Modifiers::none());
        assert!(matches!(
            rx.try_recv(),
            Ok(Action::Intent(Intent::OpenDotThread(id))) if id == "thr_smoke"
        ));
        let overview_unpin_center = dot_overview_cx
            .debug_bounds("overview-pin-dot-thread-thr_renewal")
            .expect("overview unpin button bounds")
            .center();
        dot_overview_cx.simulate_click(overview_unpin_center, gpui::Modifiers::none());
        assert!(matches!(
            rx.try_recv(),
            Ok(Action::Intent(Intent::PinDotThread { thread_id, pinned: false }))
                if thread_id == "thr_renewal"
        ));
    }

    #[gpui::test]
    fn dot_thread_turns_renders_markdown_and_collapses_protocol_activity(
        cx: &mut gpui::TestAppContext,
    ) {
        struct TurnsFixture {
            dot: ui::DotThreadView,
        }

        impl Render for TurnsFixture {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                gpui_view::dot_thread_turns(
                    &self.dot,
                    "dark",
                    presentation::shell_palette("dark", true),
                    false,
                )
            }
        }

        let dot = ui::DotThreadView {
            revision: 1,
            thread_id: "thr_smoke".into(),
            turns: vec![ui::DotTurn {
                turn_id: "turn_1".into(),
                status: Some("inProgress".into()),
                items: vec![
                    ui::DotTurnItem::UserMessage {
                        item_id: "u1".into(),
                        text: "Check **status** with `cargo test`".into(),
                        truncated: false,
                    },
                    ui::DotTurnItem::Other {
                        item_id: "o1".into(),
                        item_type: "mcpToolCall".into(),
                    },
                    ui::DotTurnItem::Other {
                        item_id: "o2".into(),
                        item_type: "functionCallOutput".into(),
                    },
                    ui::DotTurnItem::CommandExecution {
                        item_id: "c1".into(),
                        command: "cargo test".into(),
                        exit_code: Some(0),
                    },
                    ui::DotTurnItem::FileChange {
                        item_id: "f1".into(),
                        paths: vec!["apps/desktop/src/ui.rs".into()],
                    },
                    ui::DotTurnItem::AgentMessage {
                        item_id: "a1".into(),
                        text: "## Summary\n\n| Check | Result |\n| --- | --- |\n| Tests | Pass |\n\n```rust\nfn ok() -> bool { true }\n```".into(),
                        truncated: false,
                    },
                    ui::DotTurnItem::Other {
                        item_id: "o3".into(),
                        item_type: "reasoning".into(),
                    },
                ],
            }],
            ..ui::DotThreadView::default()
        };
        let (_, view_cx) = cx.add_window_view(move |_, _| TurnsFixture { dot });
        assert!(view_cx.debug_bounds("dot-thread-turns").is_some());
        assert!(view_cx.debug_bounds("conversation-track").is_some());
        assert!(view_cx.debug_bounds("dot-turn-turn_1").is_some());
        assert!(view_cx.debug_bounds("dot-item-u1").is_some());
        assert!(view_cx.debug_bounds("dot-item-o1").is_some());
        assert!(view_cx.debug_bounds("dot-item-o2").is_none());
        assert!(view_cx.debug_bounds("dot-item-c1").is_some());
        assert!(view_cx.debug_bounds("dot-item-f1").is_some());
        assert!(view_cx.debug_bounds("dot-item-a1").is_some());
        assert!(view_cx.debug_bounds("Dot table").is_some());
        assert!(view_cx.debug_bounds("dot-agent-md-a1-2-copy").is_some());
        assert!(view_cx.debug_bounds("dot-agent-md-a1-2-wrap").is_some());
        assert!(view_cx.debug_bounds("dot-item-o3").is_some());
    }
}
