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
        panel = panel.child(title("Appearance"));
        let mut themes = div().flex().flex_wrap().gap_1();
        for (theme, name, _) in palette::THEMES {
            themes = themes.child(self.button(
                theme,
                name,
                Some(self.appearance.theme == theme),
                Action::Presentation(PresentationChange::Theme(theme)),
            ));
        }
        panel = panel
            .child(themes)
            .child(self.button(
                "animations",
                "Motion",
                Some(self.appearance.animations),
                Action::Presentation(PresentationChange::Animations(!self.appearance.animations)),
            ))
            .child(self.button(
                "thinking",
                "Show reasoning",
                Some(self.appearance.thinking),
                Action::Presentation(PresentationChange::Thinking(!self.appearance.thinking)),
            ));
        use crate::presentation::CompanionLaunch;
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
        panel.child(title(management::TITLE)).children(
            management::Tab::ALL
                .map(|tab| self.button(tab.label(), tab.label(), None, Action::System(tab))),
        )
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
            panel = panel.child(format!("Current model: {}", identity(current)));
        }
        if let Some(default) = &catalog.default {
            panel = panel.child(format!("Backend default: {}", identity(default)));
        }
        if let Some((_, _, choice)) = &self.draft.model
            && matches!(source, ui::ModelSource::Directory(_))
        {
            let attributes = choice
                .profile
                .iter()
                .chain(choice.variant.iter())
                .map(|value| format!(" · {}", view::safe_text(value)))
                .collect::<String>();
            panel = panel
                .child(format!(
                    "New chat model: {}{attributes}",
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
        let query = self.field_text("model-search").trim().to_lowercase();
        let items = catalog
            .items
            .iter()
            .filter(|item| {
                [&item.name, &item.identity.provider_id, &item.identity.id]
                    .iter()
                    .any(|value| value.to_lowercase().contains(&query))
            })
            .collect::<Vec<_>>();
        if items.is_empty() {
            return panel.child("No matching models.");
        }
        for (index, item) in items.iter().enumerate() {
            let selected = self.model.as_ref() == Some(&item.identity);
            panel = panel.child(self.button(
                format!("model-{index}"),
                format!(
                    "{} · {}",
                    view::safe_text(&item.name),
                    identity(&item.identity)
                ),
                Some(selected),
                Action::Model((!selected).then(|| item.identity.clone())),
            ));
        }
        let Some(item) = items
            .into_iter()
            .find(|item| self.model.as_ref() == Some(&item.identity))
        else {
            return panel;
        };
        if !item.profiles.is_empty() {
            panel = panel.child(title("Profile"));
            if item.enabled {
                panel = panel.child(self.button(
                    "no-profile",
                    "No profile",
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
        let mut panel = column().child(title(management::TITLE)).child(self.button(
            "close-system",
            "Close system tools",
            None,
            Action::CloseSystem,
        ));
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
        let Some((revision, system)) = state.connection.revision().and_then(|revision| {
            view::visible(&state.system, Some(revision))
                .filter(|system| system.source == self.system_source())
                .map(|system| (revision, system))
        }) else {
            return panel.child(view::unavailable(&state.system, management::TITLE));
        };
        let body = management::body(
            system,
            tab,
            state.chat.session.as_ref().map(|row| row.id.as_str()),
            state.system_busy,
        );
        for note in body.notices.into_iter().chain(body.note.map(str::to_owned)) {
            panel = panel.child(note);
        }
        for row in body.rows {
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
            panel = panel.child(self.button(
                control.label.clone(),
                control.label,
                None,
                Action::SystemChange(revision, system.source.clone(), control.change),
            ));
        }
        if system.pairing.is_some()
            && matches!(
                tab,
                management::Tab::Browser | management::Tab::RemotePairing
            )
        {
            panel = panel
                .child(self.button(
                    "show-pairing",
                    "Reveal pairing secret",
                    None,
                    Action::Pairing(revision, system.source.clone(), false),
                ))
                .child(self.button(
                    "copy-pairing",
                    "Copy pairing secret",
                    None,
                    Action::Pairing(revision, system.source.clone(), true),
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
