use gpui::{FontWeight, Stateful};

use super::*;
use presentation::ShellPalette;

mod session_library;
pub(super) use session_library::{LibraryFilter, RAIL_SEARCH_FIELD, page_rail_width};

const MONO: &str = crate::fonts::MONO_FAMILY;

type Choice = (String, String, bool, Rc<dyn Fn()>);

fn effort_slider(
    variants: Vec<Option<String>>,
    current: Option<&str>,
    sender: Sender<Action>,
    palette: ShellPalette,
    window: &mut Window,
    cx: &mut App,
) -> impl IntoElement {
    use gpui::{DispatchPhase, MouseButton, MouseMoveEvent, MouseUpEvent, canvas, relative};
    use std::cell::Cell;
    let stops = variants.len() - 1;
    let selected = variants
        .iter()
        .position(|v| v.as_deref() == current)
        .unwrap_or(0);
    let drag = window
        .use_keyed_state("effort-drag", cx, |_, _| Rc::new(Cell::new(None::<f32>)))
        .read(cx)
        .clone();
    let fraction = drag.get().unwrap_or(selected as f32 / stops.max(1) as f32);
    let active = (fraction * stops as f32).round() as usize;
    let labels = variants
        .iter()
        .map(|v| view::safe_text(v.as_deref().unwrap_or("default")))
        .collect::<Vec<_>>();
    let choose = Rc::new(move |index: usize| {
        let value = variants[index].clone();
        let _ = sender.try_send(Action::Variant(value));
    });
    let bounds = Rc::new(Cell::new(Bounds::<gpui::Pixels>::default()));
    let position = {
        let bounds = bounds.clone();
        move |x: gpui::Pixels| {
            let rail = bounds.get();
            (f32::from(x - rail.origin.x) / f32::from(rail.size.width).max(1.)).clamp(0., 1.)
        }
    };
    let down = position.clone();
    let start = drag.clone();
    let keys = choose.clone();
    let control = div()
        .id("effort-slider")
        .scene_probe("effort-slider")
        .debug_selector(|| "effort-slider".into())
        .role(Role::Slider)
        .aria_label("Reasoning effort")
        .aria_min_numeric_value(0.)
        .aria_max_numeric_value(stops as f64)
        .aria_numeric_value(active as f64)
        .aria_numeric_value_step(1.)
        .aria_value(labels[active].clone())
        .focusable()
        .tab_stop(true)
        .cursor_pointer()
        .flex_1()
        .min_w_0()
        .rounded(px(5.))
        .focus_visible(move |style| style.shadow(shell::glow(palette)))
        .on_key_down(move |event, _, cx| {
            if event.keystroke.modifiers != gpui::Modifiers::default() {
                return;
            }
            let next = match event.keystroke.key.as_str() {
                "left" | "down" => selected.saturating_sub(1),
                "right" | "up" => (selected + 1).min(stops),
                "home" => 0,
                "end" => stops,
                _ => return,
            };
            keys(next);
            cx.stop_propagation();
        })
        .on_mouse_down(MouseButton::Left, move |event, window, _| {
            start.set(Some(down(event.position.x)));
            window.refresh();
        });
    let rail = div()
        .relative()
        .h(px(20.))
        .child(
            canvas(
                move |rect, _, _| bounds.set(rect),
                move |_, (), window, _| {
                    let moving = drag.clone();
                    let track = position.clone();
                    window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, _| {
                        if phase != DispatchPhase::Capture || moving.get().is_none() {
                            return;
                        }
                        moving.set(
                            (event.pressed_button == Some(MouseButton::Left))
                                .then(|| track(event.position.x)),
                        );
                        window.refresh();
                    });
                    window.on_mouse_event(move |event: &MouseUpEvent, phase, window, _| {
                        if phase == DispatchPhase::Capture
                            && event.button == MouseButton::Left
                            && drag.take().is_some()
                        {
                            choose((position(event.position.x) * stops as f32).round() as usize);
                            window.refresh();
                        }
                    });
                },
            )
            .absolute()
            .inset_0(),
        )
        .child(
            div()
                .absolute()
                .top(px(8.))
                .h(px(4.))
                .w_full()
                .rounded_full()
                .bg(rgb(palette.field_edge))
                .child(
                    div()
                        .h_full()
                        .w(relative(fraction))
                        .rounded_full()
                        .bg(rgb(palette.accent_graphic)),
                ),
        )
        .children((0..=stops).map(|i| {
            div()
                .absolute()
                .top(px(7.))
                .left(relative(i as f32 / stops.max(1) as f32))
                .ml(px(-3.))
                .size(px(6.))
                .rounded_full()
                .bg(rgb(if i <= active {
                    palette.accent_graphic
                } else {
                    palette.field_edge
                }))
        }))
        .child(
            div()
                .absolute()
                .top(px(3.))
                .left(relative(fraction))
                .ml(px(-7.))
                .size(px(14.))
                .rounded_full()
                .bg(rgb(palette.accent_graphic))
                .border_2()
                .border_color(rgb(palette.sheet))
                .shadow(shell::raised(palette))
                .debug_selector(|| "effort-thumb".into())
                .scene_probe("effort-thumb"),
        );
    control
        .child(div().mx(relative(0.5 / (stops + 1) as f32)).child(rail))
        .child(
            div()
                .flex()
                .items_center()
                .children(labels.into_iter().enumerate().map(|(i, label)| {
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_center()
                        .font_family(MONO)
                        .text_size(px(12.))
                        .text_color(rgb(palette.secondary_ink))
                        .when(i == active, |el| {
                            el.font_weight(FontWeight::BOLD)
                                .text_color(rgb(palette.current_ink))
                        })
                        .child(label)
                })),
        )
}

impl Desktop {
    pub(super) fn settings_panel(
        &mut self,
        window: &mut Window,
        cx: &mut App,
        palette: ShellPalette,
    ) -> Div {
        let state = self.state.clone();
        let phase = &state.connection.phase;
        let active_mode = state.connection.mode.unwrap_or(state.settings.mode);
        let (status_label, status_tone) = backend_status(phase);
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

        let selected = self.connection.mode;
        let (state_label, state_tone) = if selected == active_mode {
            (status_label, status_tone)
        } else {
            ("Available", Tone::Neutral)
        };
        let closing = match selected {
            Mode::Own => "Closing Desktop stops its private backend.",
            Mode::Shared => "Closing Desktop leaves its shared backend running.",
        };
        let choice = backend_choice(
            &self.sender,
            selected,
            &self.mode_focus,
            format!("{state_label}. {closing}"),
            palette,
        );
        let mut controls = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_3()
            .w_full()
            .child(state_text(state_label, state_tone, palette));
        if !matches!(phase, ui::ConnectionPhase::Disconnecting) && (!pending || changed) {
            controls = controls.child(
                primary(
                    self.button("connect", connect, None, Action::Connect),
                    palette,
                )
                .h(px(44.)),
            );
        }
        if !matches!(
            phase,
            ui::ConnectionPhase::Idle | ui::ConnectionPhase::Disconnecting
        ) {
            controls = controls.child(
                secondary(
                    self.button(
                        "disconnect",
                        "Disconnect",
                        None,
                        Action::Intent(Intent::Disconnect),
                    ),
                    palette,
                )
                .h(px(44.)),
            );
        }

        let picker = (self.settings_page == 59)
            .then(|| self.machine_picker(self.appearance.compact, palette));
        let mut machine = column()
            .gap(px(12.))
            .child(settings_pages::pref_row(
                "Active machine",
                "The machine this window runs its Sessions on.",
                self.appearance.compact,
                palette,
                settings_pages::pref_value_badge(
                    "settings-active-machine",
                    active_machine(
                        state.connection.revision().is_some(),
                        active_mode,
                        state.settings.shared_endpoint.as_deref(),
                    ),
                    palette.current_ink,
                    palette,
                ),
            ))
            .child(settings_pages::pref_row(
                "Backend",
                "Use a shared runtime or start a dedicated one.",
                self.appearance.compact,
                palette,
                choice,
            ))
            .children(picker);
        let mut connection_details = column().w_full().gap(px(12.));
        if view::shared_endpoint_visible(state.page, self.connection.mode) {
            let endpoint = self.connection.endpoint.clone();
            let field = self.field(
                "endpoint",
                "Shared backend endpoint",
                &endpoint,
                Some(Action::Connect),
                window,
                cx,
            );
            connection_details = connection_details
                .child(hint(
                    "Shared endpoint (leave blank for managed discovery)",
                    palette,
                ))
                .child(field_frame(field, palette));
        }
        connection_details = connection_details.child(caption(
            match active_mode {
                Mode::Own => "Closing Desktop stops its private backend.",
                Mode::Shared => "Closing Desktop leaves its shared backend running.",
            },
            palette,
        ));
        let connection_details = controls.child(connection_details);
        let backend = self.backend_settings_sections(&state, palette);
        let settled = state.connection.revision().is_some() && !changed;
        machine = machine.child(backend.machine);
        machine = if settled {
            machine.child(settings_pages::PrefMore::new(
                "settings-connection-more",
                vec![connection_details.into_any_element()],
                palette,
            ))
        } else {
            machine.child(connection_details)
        };

        let compact = self.appearance.compact;
        let system_visible = view::visible(&state.system, state.connection.revision())
            .filter(|view| view.source == self.system_source());
        let machine =
            flat_settings_section("settings-machine", "Connection", true, palette, machine);
        let app = self.app_preferences;
        let toggle = |next: preferences::App| -> Rc<dyn Fn()> {
            let sender = self.sender.clone();
            Rc::new(move || {
                let _ = sender.try_send(Action::AppPreferences(next));
            })
        };
        let mut updates_body = column()
            .w_full()
            .child(settings_pages::pref_row(
                "App mode",
                "",
                compact,
                palette,
                settings_pages::pref_value_badge(
                    "settings-app-mode",
                    "Desktop app",
                    palette.secondary_ink,
                    palette,
                ),
            ))
            .child(settings_pages::pref_switch_row(
                "settings-automatic-updates".to_owned(),
                "Check for updates",
                if crate::updates::supported() {
                    "Look for releases and apply them when no Session is working."
                } else {
                    "Saved for signed installations. This build checks only when you ask."
                },
                app.automatic_updates,
                true,
                compact,
                palette,
                toggle(preferences::App {
                    automatic_updates: !app.automatic_updates,
                    ..app
                }),
            ))
            .child(desktop_update_panel(
                &state.desktop_update,
                &state.connection.phase,
                (
                    self.update_relaunch_blocked(),
                    self.update_relaunch.attempted(),
                ),
                &self.updates_focus,
                self.sender.clone(),
                palette,
            ))
            .child({
                let sender = self.sender.clone();
                settings_pages::pref_link_row(
                    "settings-machine-status".to_owned(),
                    "Machine status",
                    "Your connection and background runtime.",
                    "Machine status",
                    compact,
                    palette,
                    Rc::new(move || {
                        let _ = sender.try_send(Action::SettingsPage(59));
                    }),
                )
            })
            .child(settings_pages::pref_heading("Diagnostics", false, palette))
            .child(settings_pages::pref_switch_row(
                "settings-connection-details".to_owned(),
                "Show connection details",
                "Display the backend connection and its address.",
                app.connection_details,
                true,
                compact,
                palette,
                toggle(preferences::App {
                    connection_details: !app.connection_details,
                    ..app
                }),
            ));
        updates_body = updates_body.child({
            let sender = self.sender.clone();
            settings_pages::pref_link_row(
                "settings-app-privacy".to_owned(),
                "Privacy & permissions",
                "Manage storage of diagnostic data.",
                "Privacy & permissions",
                compact,
                palette,
                Rc::new(move || {
                    let _ = sender.try_send(Action::SettingsPage(61));
                }),
            )
        });
        if let Some(notice) = &self.app_preferences_notice {
            updates_body = updates_body.child(caption(view::safe_text(notice), palette));
        }
        if app.connection_details {
            updates_body = updates_body.child(settings_pages::pref_row(
                "Connection",
                match self.connection.mode {
                    Mode::Shared => {
                        let endpoint = self.connection.endpoint.trim();
                        if endpoint.is_empty() {
                            "Shared backend · managed discovery".to_owned()
                        } else {
                            format!("Shared backend · {}", view::safe_text(endpoint))
                        }
                    }
                    Mode::Own => "Own backend · private local runtime".to_owned(),
                },
                compact,
                palette,
                settings_pages::pref_value_badge(
                    "settings-app-connection-state",
                    status_label,
                    palette.current_ink,
                    palette,
                ),
            ));
        }
        let updates = flat_settings_section(
            "settings-updates",
            "Application",
            true,
            palette,
            updates_body,
        );
        let selected = self.settings_page;
        let link = |id: &'static str, _: &'static str, section: Stateful<Div>| {
            let target = match id {
                "settings-machine" => 59,
                "settings-attention" => 51,
                "settings-voice" => 56,
                "settings-shortcuts" => 52,
                "settings-models" => 54,
                "settings-mcp" => 60,
                "settings-updates" | "settings-diagnostics" => 62,
                "settings-permissions" => 61,
                _ => return None,
            };
            if target != selected {
                return None;
            }
            Some(if id == "settings-updates" {
                section.anchor_scroll(Some(self.updates_anchor.clone()))
            } else {
                section
            })
        };
        let mut page = column()
            .gap(if settings_pages::is_flat_settings_page(selected) {
                px(0.)
            } else {
                px(16.)
            })
            .children(link("settings-machine", "Machine", machine))
            .children(link("settings-updates", "Updates", updates));
        if selected == 49 {
            page = page.child(self.appearance_settings(palette));
        }
        if selected == 51 {
            let attention = self.attention_output.settings;
            let volume = (attention.volume * 100.).round().clamp(0., 100.) as u8;
            let toggle_attention = |id: &'static str,
                                    label: &'static str,
                                    desc: &'static str,
                                    value: bool,
                                    next: preferences::Attention,
                                    enabled: bool| {
                let sender = self.sender.clone();
                settings_pages::pref_switch_row(
                    id.to_owned(),
                    label,
                    desc,
                    value,
                    enabled,
                    compact,
                    palette,
                    Rc::new(move || {
                        let _ = sender.try_send(Action::Attention(next));
                    }),
                )
            };
            let mut attention_page = div()
                .id("settings-attention")
                .scene_probe("settings-attention")
                .role(Role::Group)
                .aria_label("Notifications")
                .flex()
                .flex_col()
                .w_full();
            let delivery = if attention.enabled {
                attention
            } else {
                preferences::Attention {
                    notifications: false,
                    sound: false,
                    ..attention
                }
            };
            attention_page =
                attention_page.child(settings_pages::pref_heading("Attention", true, palette));
            for (id, label, desc, value, next) in [
                (
                    "Needs your input",
                    "Needs your input",
                    "Questions and decisions waiting for you.",
                    attention.needs_input,
                    preferences::Attention {
                        needs_input: !attention.needs_input,
                        ..attention
                    },
                ),
                (
                    "Task complete",
                    "Task complete",
                    "",
                    attention.task_complete,
                    preferences::Attention {
                        task_complete: !attention.task_complete,
                        ..attention
                    },
                ),
                (
                    "Task failed",
                    "Task failed",
                    "",
                    attention.task_failed,
                    preferences::Attention {
                        task_failed: !attention.task_failed,
                        ..attention
                    },
                ),
            ] {
                attention_page =
                    attention_page.child(toggle_attention(id, label, desc, value, next, true));
            }
            attention_page = attention_page
                .child(settings_pages::pref_heading("Delivery", false, palette))
                .child(toggle_attention(
                    "Attention sound",
                    "Attention sound",
                    "Use the selected audio cue.",
                    delivery.sound,
                    preferences::Attention {
                        enabled: true,
                        sound: !delivery.sound,
                        ..delivery
                    },
                    true,
                ))
                .child(toggle_attention(
                    "System alerts",
                    "System alerts",
                    "Show alerts outside YCoding.",
                    delivery.notifications,
                    preferences::Attention {
                        enabled: true,
                        notifications: !delivery.notifications,
                        ..delivery
                    },
                    true,
                ))
                .child(attention_choices(
                    attention,
                    self.sender.clone(),
                    compact,
                    palette,
                ))
                .child({
                    let access = &self.attention_output.authorization;
                    let request = access.can_request();
                    let hint = if delivery.notifications {
                        access
                            .notice()
                            .unwrap_or(if access.allowed() == Some(true) {
                                "macOS allows notifications."
                            } else {
                                "Check whether macOS allows notifications."
                            })
                    } else {
                        "Turn on System alerts to check notification access."
                    };
                    let action = if delivery.notifications {
                        self.button(
                            "attention-check-access",
                            if request {
                                "Request access"
                            } else {
                                "Check access"
                            },
                            None,
                            Action::NotificationAccess { request },
                        )
                        .min_w(px(136.))
                        .into_any_element()
                    } else {
                        div().min_w(px(136.)).into_any_element()
                    };
                    settings_pages::pref_row("Notification access", hint, compact, palette, action)
                        .min_h(px(if compact { 80. } else { 96. }))
                })
                .child({
                    let sender = self.sender.clone();
                    settings_pages::pref_link_row(
                        "settings-attention-voice".to_owned(),
                        "Voice & audio",
                        "Set voice chat and Live Control sounds.",
                        "Voice & audio",
                        compact,
                        palette,
                        Rc::new(move || {
                            let _ = sender.try_send(Action::SettingsPage(56));
                        }),
                    )
                })
                .child(settings_pages::PrefMore::new(
                    "settings-attention-more",
                    vec![
                        toggle_attention(
                            "Enable attention",
                            "Enable attention",
                            "Turns every alert and sound on or off.",
                            attention.enabled,
                            preferences::Attention {
                                enabled: !attention.enabled,
                                ..attention
                            },
                            true,
                        )
                        .into_any_element(),
                        settings_pages::pref_row(
                            "Sound volume",
                            format!("Playback level: {volume}%"),
                            compact,
                            palette,
                            if attention.enabled && attention.sound {
                                attention_volume_controls(attention, self.sender.clone(), palette)
                                    .into_any_element()
                            } else {
                                div()
                                    .font_family(MONO)
                                    .text_size(px(14.))
                                    .text_color(rgb(palette.secondary_ink))
                                    .child(format!("{volume}%"))
                                    .into_any_element()
                            },
                        )
                        .into_any_element(),
                    ],
                    palette,
                ));
            page = page.child(attention_page);
        }

        page = page.children(link(
            "settings-voice",
            "Voice & audio",
            flat_settings_section(
                "settings-voice",
                "Current voice",
                true,
                palette,
                self.voice_rows(compact, palette),
            ),
        ));

        if selected == 52 {
            page = page.child(shortcut_section(
                &self.shortcuts,
                &self.sender,
                compact,
                palette,
            ));
        }

        if selected == 54 {
            let revision = state.connection.revision();
            let source = self.system_source();
            let interval_read = view::visible(&state.backend_settings, revision)
                .filter(|settings| settings.source == source)
                .map(|settings| &settings.quota_refresh);
            let provider_sender = self.sender.clone();
            page = page.child(
                div()
                    .id("settings-models")
                    .scene_probe("settings-models")
                    .role(Role::Group)
                    .aria_label("Models & providers")
                    .flex()
                    .flex_col()
                    .w_full()
                    .child({
                        let revision = self.state.connection.revision();
                        let source = self.model_source();
                        let read = match &self.state.models {
                            Read::Ready(catalog)
                                if Some(catalog.revision) == revision
                                    && catalog.value.source == source =>
                            {
                                Ok(&catalog.value)
                            }
                            Read::Ready(_) | Read::Loading => Err("Loading models…".to_owned()),
                            Read::Failed(message) => Err(view::safe_text(message)),
                            Read::Unavailable => {
                                Err("Connect to a backend to choose these.".to_owned())
                            }
                        };
                        conversation_section(
                            read,
                            self.staged_model_choice(),
                            self.conversation_menu,
                            compact,
                            &self.sender,
                            palette,
                        )
                    })
                    .child(self.quota_interval_rows(&state, interval_read, compact, palette))
                    .child(settings_pages::pref_heading(
                        "Related pages",
                        false,
                        palette,
                    ))
                    .child(settings_pages::pref_row(
                        "Provider registry",
                        "Manage configured providers, accounts, and models.",
                        compact,
                        palette,
                        settings_pages::pref_plain_link(
                            "settings-providers".to_owned(),
                            "Open providers".to_owned(),
                            "Open providers".to_owned(),
                            palette,
                            Rc::new(move || {
                                let _ = provider_sender
                                    .try_send(Action::System(management::Tab::Providers));
                            }),
                        )
                        .track_focus(&self.settings_service_focus),
                    ))
                    .child({
                        let accounts = self.sender.clone();
                        settings_pages::pref_link_row(
                            "settings-provider-accounts".to_owned(),
                            "Provider accounts",
                            "",
                            "Provider accounts",
                            compact,
                            palette,
                            Rc::new(move || {
                                let _ = accounts.try_send(Action::OpenScreen(103));
                            }),
                        )
                    }),
            );
        }

        if let Some(integrations) = backend.integrations {
            page = page.children(link("settings-mcp", "Integrations", integrations));
        }
        if let Some(diagnostics) = backend.diagnostics {
            page = page.children(link("settings-diagnostics", "Diagnostics", diagnostics));
        }
        if let Some(permissions) = backend.permissions {
            page = page.children(link("settings-permissions", "Permissions", permissions));
        }
        let page = match selected {
            50 => {
                let revision = state.connection.revision();
                let session_companion =
                    revision
                        .zip(state.chat.session.as_ref())
                        .and_then(|(rev, session)| {
                            state.companion.as_ref().filter(|data| {
                                data.owner.revision == rev
                                    && data.owner.generation == state.connection.generation
                                    && data.owner.session == session.id
                            })
                        });
                let policy = session_companion.and_then(|data| match &data.context {
                    Read::Ready(context) => context.policy.as_ref().ok(),
                    _ => None,
                });
                let policy_error = session_companion.and_then(|data| match &data.context {
                    Read::Ready(context) => context.policy.as_ref().err().map(String::as_str),
                    Read::Failed(error) => Some(error.as_str()),
                    _ => None,
                });
                let defaults = session_companion.and_then(|data| match &data.context {
                    Read::Ready(context) => context.defaults.as_ref().ok().copied(),
                    _ => None,
                });
                let draft_goal = self.draft.goal();
                let directories =
                    view::visible(&state.chat.directories, revision).map(Vec::as_slice);
                let directories_unavailable = directories
                    .is_none()
                    .then(|| view::unavailable(&state.chat.directories, "Workspaces"));
                let display =
                    session_display_choices(self.appearance, self.sender.clone(), palette);
                let writable = !state.backend_settings_busy && !state.backend_settings_review;
                let session_defaults = view::visible(&state.backend_settings, revision)
                    .filter(|settings| settings.source == self.system_source())
                    .and_then(|settings| match &settings.session_defaults {
                        Read::Ready(defaults) => Some(*defaults),
                        _ => None,
                    });
                let autonomy_on = session_defaults.is_some_and(|defaults| {
                    defaults
                        .modes
                        .0
                        .iter()
                        .any(|mode| *mode != ui::Autonomy::Manual)
                });
                let autonomy_action = session_defaults.filter(|_| writable).map(|_| {
                    Action::BackendSettingsChange(ui::BackendSettingsChange::AutonomyDefault(
                        !autonomy_on,
                    ))
                });
                let execution = session_defaults.and_then(|defaults| defaults.execution);
                let sandboxed = execution == Some(ui::ExecutionMode::Sandboxed);
                let sandbox_action = execution.filter(|_| writable).map(|_| {
                    Action::BackendSettingsChange(ui::BackendSettingsChange::SandboxDefault(
                        !sandboxed,
                    ))
                });
                let autonomy_hint = if session_defaults.is_some() {
                    "New sessions continue working between steps."
                } else {
                    "The backend sent no value."
                };
                let sandbox_hint = if execution.is_some() {
                    "Isolate commands from the host in new sessions."
                } else {
                    "The backend sent no value."
                };
                let switch = |id: &str, label: &str, on: bool, action: Option<Action>| {
                    let sender = self.sender.clone();
                    settings_pages::pref_toggle_button(
                        id.to_owned(),
                        label.to_owned(),
                        on,
                        action.is_some(),
                        palette,
                        Rc::new(move || {
                            if let Some(action) = action.clone() {
                                let _ = sender.try_send(action);
                            }
                        }),
                    )
                };
                let goal = policy
                    .and_then(|policy| policy.goal.as_ref())
                    .map_or_else(|| "No goal".to_owned(), |(text, _)| view::safe_text(text));
                let goal_sender = self.sender.clone();
                let paste_choices = [(true, "Compact"), (false, "Full text")]
                    .map(|(compact_paste, label)| {
                        let sender = self.sender.clone();
                        let change = PresentationChange::CompactPaste(compact_paste);
                        let activate: Rc<dyn Fn()> = Rc::new(move || {
                            let _ = sender.try_send(Action::Presentation(change));
                        });
                        (
                            format!("settings-paste-{compact_paste}"),
                            label.to_owned(),
                            change.apply(self.appearance) == self.appearance,
                            activate,
                        )
                    })
                    .to_vec();
                let pastes = paste_choices
                    .iter()
                    .find(|choice| choice.2)
                    .map_or_else(String::new, |choice| choice.1.clone());
                let grouping = [
                    (presentation::Grouping::Auto, "Grouped"),
                    (presentation::Grouping::Separate, "Separate"),
                ]
                .map(|(grouping, label)| {
                    let change = PresentationChange::Grouping(grouping);
                    let selected = change.apply(self.appearance) == self.appearance;
                    settings_pages::pref_segment_button(
                        self.button(
                            format!("settings-tool-calls-{label}"),
                            label,
                            Some(selected),
                            Action::Presentation(change),
                        ),
                        selected,
                        palette,
                    )
                });
                let model_sender = self.sender.clone();
                let workspace = workspace_settings_section(
                    WorkspaceSettingsInput {
                        connected: revision.is_some(),
                        session: state.chat.session.as_ref(),
                        policy,
                        policy_error,
                        defaults,
                        session_busy: state.session_action.busy,
                        draft_autonomy: self.draft.autonomy,
                        draft_goal: draft_goal.as_deref(),
                        draft_directory: self.draft.directory.as_deref(),
                        draft_locked: self.draft.locked(),
                        directories,
                        directories_unavailable: directories_unavailable.as_deref(),
                        compact,
                    },
                    self.sender.clone(),
                    palette,
                );
                page.child(settings_pages::pref_heading(
                    "Session defaults",
                    true,
                    palette,
                ))
                .child(settings_pages::pref_row(
                    "Autonomy",
                    autonomy_hint,
                    compact,
                    palette,
                    switch(
                        "settings-autonomy-switch",
                        "Autonomy",
                        autonomy_on,
                        autonomy_action,
                    ),
                ))
                .child(settings_pages::pref_row(
                    "Sandbox",
                    sandbox_hint,
                    compact,
                    palette,
                    switch(
                        "settings-sandbox-switch",
                        "Sandbox",
                        sandboxed,
                        sandbox_action,
                    ),
                ))
                .child(settings_pages::pref_row(
                    "Session goal",
                    "Update the current objective.",
                    compact,
                    palette,
                    settings_pages::pref_plain_link(
                        "settings-goal".to_owned(),
                        goal,
                        "Open session to manage goal".to_owned(),
                        palette,
                        Rc::new(move || {
                            let _ = goal_sender.try_send(Action::Intent(Intent::Show(Page::Chat)));
                        }),
                    ),
                ))
                .child(settings_pages::pref_heading("Conversation", false, palette))
                .child(settings_pages::pref_row(
                    "Tool calls",
                    "Group related activity in the transcript.",
                    compact,
                    palette,
                    div().flex().gap(px(2.)).children(grouping),
                ))
                .child(settings_pages::pref_row(
                    "Collapse long pastes",
                    "Large text stays editable.",
                    compact,
                    palette,
                    settings_pages::PrefMenu::new(
                        "settings-pastes",
                        "Collapse long pastes",
                        pastes,
                        paste_choices,
                        palette,
                    ),
                ))
                .child(settings_pages::pref_link_row(
                    "settings-model-reasoning".to_owned(),
                    "Model & reasoning",
                    "Use your own model and variant.",
                    "Model & reasoning",
                    compact,
                    palette,
                    Rc::new(move || {
                        let _ = model_sender.try_send(Action::SettingsPage(54));
                    }),
                ))
                .child(settings_pages::PrefMore::new(
                    "settings-workspace-more",
                    vec![workspace.into_any_element(), display.into_any_element()],
                    palette,
                ))
                .child(settings_pages::pref_heading(
                    "Related pages",
                    false,
                    palette,
                ))
                .child({
                    let sender = self.sender.clone();
                    settings_pages::pref_link_row(
                        "settings-workspace-header".to_owned(),
                        "Workspaces",
                        "",
                        "Workspaces",
                        compact,
                        palette,
                        Rc::new(move || {
                            let _ = sender.try_send(Action::Intent(Intent::Show(Page::Workspaces)));
                        }),
                    )
                })
            }
            53 => {
                let office_sender = self.sender.clone();
                page.child(office_settings_rows(
                    &self.office_store,
                    compact,
                    palette,
                    self.office_handler(),
                ))
                .child(settings_pages::pref_heading(
                    "Related pages",
                    false,
                    palette,
                ))
                .child(settings_pages::pref_link_row(
                    "settings-office".to_owned(),
                    "Office floor",
                    "Inspect agents and live activity on the Office floor.",
                    "Open Office floor",
                    compact,
                    palette,
                    Rc::new(move || {
                        let _ = office_sender.try_send(Action::OpenOffice);
                    }),
                ))
            }
            55 => {
                let revision = state.connection.revision();
                let session_agent = view::displayable(&state.chat.transcript, &state.connection)
                    .filter(|_| state.chat.session.is_some())
                    .and_then(|messages| {
                        messages
                            .iter()
                            .rev()
                            .find(|message| !message.from_user && !message.author.is_empty())
                            .map(|message| view::safe_text(&message.author))
                    });
                let system = view::visible(&state.system, revision)
                    .filter(|view| view.source == self.system_source());
                let catalog =
                    view::scoped_catalog(&state, &self.model_source(), self.mention_directory());
                let backend = view::visible(&state.backend_settings, revision)
                    .filter(|settings| settings.source == self.system_source());
                page.child(agents_settings_section(
                    AgentsSettingsInput {
                        settings: backend.map(|settings| &settings.agent_settings),
                        notice: state.backend_settings_notice.as_deref(),
                        writable: !state.backend_settings_busy && !state.backend_settings_review,
                        has_session: state.chat.session.is_some(),
                        session_agent,
                        selected_session: state.chat.selected_session.as_deref(),
                        system,
                        catalog,
                        compact,
                    },
                    self.sender.clone(),
                    palette,
                ))
            }
            57 => page.child(self.meeting_defaults(compact, palette)),
            58 => self
                .live_settings_page(page, compact, palette)
                .child(related_rows(
                    &self.sender,
                    &LIVE_RELATED_PAGES,
                    compact,
                    palette,
                ))
                .child(settings_pages::PrefMore::new(
                    "settings-live-more",
                    vec![
                        self.button(
                            "settings-control-browser",
                            "Browser targets",
                            None,
                            Action::System(management::Tab::Browser),
                        )
                        .into_any_element(),
                    ],
                    palette,
                )),
            59 => {
                let revision = state.connection.revision();
                let remote = revision.zip(system_visible).and_then(|(revision, view)| {
                    management::body_with_remote(
                        view,
                        management::Tab::RemotePairing,
                        state.chat.session.as_ref().map(|row| row.id.as_str()),
                        state.system_busy,
                        state.remote_pending,
                    )
                    .controls
                    .into_iter()
                    .find_map(|control| match control.change {
                        ui::SystemChange::RemoteSet(next) => Some((
                            !next,
                            control.enabled,
                            Action::SystemChange(revision, view.source.clone(), control.change),
                        )),
                        _ => None,
                    })
                });
                let remote_control = match remote {
                    Some((on, enabled, action)) => {
                        let sender = self.sender.clone();
                        settings_pages::pref_toggle_button(
                            "settings-remote-access".to_owned(),
                            "Remote access".to_owned(),
                            on,
                            enabled,
                            palette,
                            Rc::new(move || {
                                let _ = sender.try_send(action.clone());
                            }),
                        )
                        .into_any_element()
                    }
                    None => settings_pages::pref_value_badge(
                        "settings-remote-access",
                        "Runtime sent no value",
                        palette.secondary_ink,
                        palette,
                    )
                    .into_any_element(),
                };
                let devices_sender = self.sender.clone();
                let manager_sender = self.sender.clone();
                let pair_sender = self.sender.clone();
                page.child(settings_pages::pref_heading(
                    "Remote & pairing",
                    false,
                    palette,
                ))
                .child(settings_pages::pref_row(
                    "Remote access",
                    "Manage access from your other devices.",
                    compact,
                    palette,
                    remote_control,
                ))
                .child(settings_pages::pref_link_row(
                    "settings-paired-devices".to_owned(),
                    "Paired devices",
                    "Registered devices and account details.",
                    "Paired devices",
                    compact,
                    palette,
                    Rc::new(move || {
                        let _ = devices_sender.try_send(Action::SettingsPage(63));
                    }),
                ))
                .child(settings_pages::pref_heading(
                    "Related pages",
                    false,
                    palette,
                ))
                .child(settings_pages::pref_link_row(
                    "settings-machine-manager".to_owned(),
                    "Machine manager",
                    "",
                    "Machine manager",
                    compact,
                    palette,
                    Rc::new(move || {
                        let _ = manager_sender.try_send(Action::OpenScreen(109));
                    }),
                ))
                .child(settings_pages::pref_link_row(
                    "settings-pair-device".to_owned(),
                    "Pair a device",
                    "",
                    "Pair a device",
                    compact,
                    palette,
                    Rc::new(move || {
                        let _ =
                            pair_sender.try_send(Action::System(management::Tab::RemotePairing));
                    }),
                ))
            }
            61 => {
                let telemetry_detail =
                    view::visible(&state.backend_settings, state.connection.revision())
                        .filter(|settings| settings.source == self.system_source())
                        .map_or(
                            "Local measurements unavailable.",
                            |settings| match &settings.telemetry {
                                Read::Ready(Some(true)) => "Local latency diagnostics are enabled.",
                                Read::Ready(Some(false)) => {
                                    "Local latency diagnostics are disabled."
                                }
                                Read::Ready(None) => {
                                    "Local latency diagnostics consent is undecided."
                                }
                                Read::Loading => "Loading local measurement consent…",
                                Read::Failed(_) => "Could not load local measurement consent.",
                                Read::Unavailable => "Local measurements unavailable.",
                            },
                        );
                let diag_sender = self.sender.clone();
                let measurements =
                    view::visible(&state.backend_settings, state.connection.revision())
                        .filter(|settings| settings.source == self.system_source());
                let consent = measurements.and_then(|settings| match &settings.telemetry {
                    Read::Ready(consent) => Some(*consent),
                    _ => None,
                });
                let saved = measurements
                    .and_then(|settings| match &settings.saved_permissions {
                        Read::Ready(items) if items.is_empty() => Some("None".to_owned()),
                        Read::Ready(items) => Some(items.len().to_string()),
                        _ => None,
                    })
                    .unwrap_or_else(|| "Runtime sent no value".to_owned());
                let writable = consent.is_some()
                    && !state.backend_settings_busy
                    && !state.backend_settings_review;
                let save = consent != Some(Some(true));
                let save_sender = self.sender.clone();
                let open_diagnostics = self.sender.clone();
                let mut page =
                    page.child(settings_pages::pref_heading("On this Mac", true, palette));
                for (id, title, detail, capability) in [
                    (
                        "privacy-accessibility",
                        "Accessibility",
                        "Keyboard and pointer control.",
                        crate::live_control::Capability::Accessibility,
                    ),
                    (
                        "privacy-screen",
                        "Screen & system audio",
                        "Visual context and system audio capture.",
                        crate::live_control::Capability::ScreenRecording,
                    ),
                    (
                        "privacy-microphone",
                        "Microphone",
                        "Voice chat and optional meeting audio.",
                        crate::live_control::Capability::Microphone,
                    ),
                ] {
                    page = page.child(settings_pages::pref_row(
                        title,
                        detail,
                        compact,
                        palette,
                        settings_pages::pref_value_badge(
                            id,
                            self.mac_grant_label(capability),
                            palette.secondary_ink,
                            palette,
                        ),
                    ));
                }
                let page = page
                    .child(settings_pages::pref_heading("Data", false, palette))
                    .child(settings_pages::pref_switch_row(
                        "settings-save-measurements".to_owned(),
                        "Save local measurements",
                        "Store timing data without prompts or replies.",
                        consent == Some(Some(true)),
                        writable,
                        compact,
                        palette,
                        Rc::new(move || {
                            let _ = save_sender.try_send(Action::BackendSettingsChange(
                                ui::BackendSettingsChange::Telemetry(save),
                            ));
                        }),
                    ))
                    .child(settings_pages::pref_row(
                        "Saved permissions",
                        "Rules remembered for this workspace.",
                        compact,
                        palette,
                        settings_pages::pref_value_badge(
                            "privacy-saved-permissions",
                            saved,
                            palette.secondary_ink,
                            palette,
                        ),
                    ))
                    .child(settings_pages::pref_link_row(
                        "settings-privacy-connection-diagnostics".to_owned(),
                        "Diagnostics",
                        "Connection and latency details.",
                        "Diagnostics",
                        compact,
                        palette,
                        Rc::new(move || {
                            let _ = open_diagnostics.try_send(Action::SettingsPage(62));
                        }),
                    ));
                page.child(related_rows(
                    &self.sender,
                    &PRIVACY_RELATED_PAGES,
                    compact,
                    palette,
                ))
                .child(settings_pages::PrefMore::new(
                    "settings-privacy-more",
                    vec![
                        settings_pages::pref_row(
                            "Browser access",
                            "Manage paired browser tabs and permissions.",
                            compact,
                            palette,
                            settings_pages::pref_option_button(
                                self.button(
                                    "settings-privacy",
                                    "Manage browser access",
                                    None,
                                    Action::System(management::Tab::Browser),
                                ),
                                palette,
                            ),
                        )
                        .into_any_element(),
                        settings_pages::pref_row(
                            "Local measurements",
                            telemetry_detail,
                            compact,
                            palette,
                            settings_pages::pref_plain_link(
                                "settings-privacy-diagnostics".to_owned(),
                                "App & diagnostics".to_owned(),
                                "Open App & diagnostics".to_owned(),
                                palette,
                                Rc::new(move || {
                                    let _ = diag_sender.try_send(Action::SettingsPage(62));
                                }),
                            ),
                        )
                        .into_any_element(),
                    ],
                    palette,
                ))
            }
            62 => APP_RELATED_PAGES.iter().fold(
                page.child(settings_pages::pref_heading(
                    "Related pages",
                    false,
                    palette,
                )),
                |page, (id, label, target)| {
                    let sender = self.sender.clone();
                    let target = *target;
                    page.child(settings_pages::pref_link_row(
                        (*id).to_owned(),
                        label,
                        "",
                        label,
                        compact,
                        palette,
                        Rc::new(move || {
                            let _ = sender.try_send(Action::Management(
                                management_console::Action::Open(target),
                            ));
                        }),
                    ))
                },
            ),
            63 => {
                let account = self.account_devices(false, compact, window, cx, palette);
                let endpoint = self.connection.endpoint.trim();
                let endpoint_opt = (!endpoint.is_empty()).then_some(endpoint);
                let pairing_present = system_visible
                    .and_then(|view| view.pairing.as_ref())
                    .is_some();
                page.child(account).child(account_devices_section(
                    self.connection.mode,
                    status_label,
                    endpoint_opt,
                    Some(pairing_present),
                    compact,
                    self.sender.clone(),
                    palette,
                ))
            }
            _ => page,
        };
        let width = f32::from(window.viewport_size().width);
        let narrow = width <= 760.;
        let mut layout = div().flex().flex_1().min_h_0().min_w_0();
        if !narrow || self.settings_list_open {
            layout = layout.child(self.settings_navigation(window, cx, palette));
            if narrow {
                return layout;
            }
        }
        let label = screen_index::entry(selected).map_or("Settings", |page| page.label);
        let gutter = if narrow {
            21.
        } else if width <= 1000. {
            30.
        } else {
            (width * 0.065).clamp(32., 121.)
        };
        layout.child(
            reading_region(
                scroll_viewport(div(), "settings-body")
                    .bg(rgb(palette.canvas))
                    .min_w_0()
                    .track_focus(&self.settings_body_focus),
                &self.settings_scroll,
                label,
                palette,
            )
            .px(px(gutter))
            .pt(px(if narrow {
                17.
            } else if width <= 1000. {
                32.
            } else {
                (width * 0.04).clamp(30., 58.)
            }))
            .pb(px(65.))
            .child(
                column()
                    .w_full()
                    .max_w(px(865.))
                    .mx_auto()
                    .gap_4()
                    .when(narrow, |body| {
                        body.child(self.button(
                            "settings-back",
                            "All settings",
                            None,
                            Action::SettingsPage(0),
                        ))
                    })
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(12.))
                            .mb(px(if settings_pages::is_flat_settings_page(selected) {
                                if narrow { 16. } else { 20. }
                            } else {
                                0.
                            }))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(12.))
                                    .min_w_0()
                                    .child(
                                        div()
                                            .text_size(px((width * 0.024).clamp(27., 34.)))
                                            .line_height(px(42.))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(rgb(palette.ink))
                                            .truncate()
                                            .child(label),
                                    ),
                            )
                            .when(settings_pages::is_flat_settings_page(selected) || matches!(selected, 56..=58), |row| {
                                let action: Option<AnyElement> = match selected {
                                    56 => {
                                        let sender = self.sender.clone();
                                        Some(
                                            settings_pages::pref_header_action(
                                                "reset-voice".to_owned(),
                                                "Reset",
                                                Some(icons::Icon::Undo),
                                                palette,
                                                Rc::new(move || {
                                                    let defaults =
                                                        crate::voice_audio::Prefs::default();
                                                    for action in [
                                                        voice::Action::Prefer(
                                                            defaults.persona,
                                                            defaults.cue,
                                                        ),
                                                        voice::Action::Output(None),
                                                    ] {
                                                        let _ = sender
                                                            .try_send(Action::Voice(action));
                                                    }
                                                }),
                                            )
                                            .into_any_element(),
                                        )
                                    }
                                    57 => {
                                        let sender = self.sender.clone();
                                        Some(
                                            settings_pages::pref_header_action(
                                                "meeting-settings-reset".to_owned(),
                                                "Reset",
                                                Some(icons::Icon::Undo),
                                                palette,
                                                Rc::new(move || {
                                                    let _ = sender.try_send(Action::Meeting(
                                                        super::meeting::Action::ResetSettings,
                                                    ));
                                                }),
                                            )
                                            .into_any_element(),
                                        )
                                    }
                                    62 => {
                                        let sender = self.sender.clone();
                                        Some(
                                            settings_pages::pref_header_action(
                                                "reset-app".to_owned(),
                                                "Reset",
                                                Some(icons::Icon::Undo),
                                                palette,
                                                Rc::new(move || {
                                                    let _ =
                                                        sender.try_send(Action::AppPreferences(
                                                            preferences::App::default(),
                                                        ));
                                                }),
                                            )
                                            .into_any_element(),
                                        )
                                    }
                                    49 => {
                                        let sender = self.sender.clone();
                                        Some(
                                            settings_pages::pref_header_action(
                                                "reset-appearance".to_owned(),
                                                "Reset",
                                                Some(icons::Icon::Undo),
                                                palette,
                                                Rc::new(move || {
                                                    let _ = sender.try_send(Action::Presentation(
                                                        PresentationChange::ResetAppearance,
                                                    ));
                                                }),
                                            )
                                            .into_any_element(),
                                        )
                                    }
                                    50 => {
                                        let sender = self.sender.clone();
                                        Some(
                                            settings_pages::pref_header_action(
                                                "reset-workspace".to_owned(),
                                                "Reset",
                                                Some(icons::Icon::Undo),
                                                palette,
                                                Rc::new(move || {
                                                    for action in [
                                                        Action::Autonomy(None),
                                                        Action::Presentation(
                                                            PresentationChange::Grouping(
                                                                presentation::Grouping::Auto,
                                                            ),
                                                        ),
                                                        Action::Presentation(
                                                            PresentationChange::CompactPaste(true),
                                                        ),
                                                    ] {
                                                        let _ = sender.try_send(action);
                                                    }
                                                }),
                                            )
                                            .into_any_element(),
                                        )
                                    }
                                    51 => {
                                        let sender = self.sender.clone();
                                        Some(
                                            settings_pages::pref_header_action(
                                                "reset-attention".to_owned(),
                                                "Reset",
                                                Some(icons::Icon::Undo),
                                                palette,
                                                Rc::new(move || {
                                                    let _ = sender.try_send(Action::Attention(
                                                        preferences::Attention::default(),
                                                    ));
                                                }),
                                            )
                                            .into_any_element(),
                                        )
                                    }
                                    52 => {
                                        if self.shortcuts.can_reset_all() {
                                            let sender = self.sender.clone();
                                            Some(
                                                settings_pages::pref_header_action(
                                                    "Reset all shortcuts".to_owned(),
                                                    "Reset",
                                                    Some(icons::Icon::Undo),
                                                    palette,
                                                    Rc::new(move || {
                                                        let _ =
                                                            sender.try_send(Action::ResetShortcuts);
                                                    }),
                                                )
                                                .into_any_element(),
                                            )
                                        } else {
                                            Some(
                                                unavailable_control(
                                                    "disabled-Reset all shortcuts".to_owned(),
                                                    "Reset",
                                                    "Reset all shortcuts",
                                                    palette,
                                                )
                                                .into_any_element(),
                                            )
                                        }
                                    }
                                    53 => {
                                        let handler = self.office_handler();
                                        Some(
                                            settings_pages::pref_header_action(
                                                "office-pref-reset".to_owned(),
                                                "Reset",
                                                Some(icons::Icon::Undo),
                                                palette,
                                                Rc::new(move || {
                                                    handler(office::OfficeAction::ResetPreferences);
                                                }),
                                            )
                                            .into_any_element(),
                                        )
                                    }
                                    55 => {
                                        let sender = self.sender.clone();
                                        Some(
                                            settings_pages::pref_header_action(
                                                "reset-agents".to_owned(),
                                                "Reset",
                                                Some(icons::Icon::Undo),
                                                palette,
                                                Rc::new(move || {
                                                    let _ = sender.try_send(
                                                        Action::BackendSettingsChange(
                                                            ui::BackendSettingsChange::AgentDefaults,
                                                        ),
                                                    );
                                                }),
                                            )
                                            .into_any_element(),
                                        )
                                    }
                                    54 => {
                                        let sender = self.sender.clone();
                                        Some(
                                            settings_pages::pref_header_action(
                                                "reset-models".to_owned(),
                                                "Reset",
                                                Some(icons::Icon::Undo),
                                                palette,
                                                Rc::new(move || {
                                                    let _ = sender.try_send(
                                                        Action::BackendSettingsChange(
                                                            ui::BackendSettingsChange::QuotaRefreshInterval(300),
                                                        ),
                                                    );
                                                }),
                                            )
                                            .into_any_element(),
                                        )
                                    }
                                    58 => {
                                        let sender = self.sender.clone();
                                        let highlights = self.live.anchors.highlights();
                                        Some(
                                            settings_pages::pref_header_action(
                                                "reset-live".to_owned(),
                                                "Reset",
                                                Some(icons::Icon::Undo),
                                                palette,
                                                Rc::new(move || {
                                                    let _ = sender.try_send(Action::Live(
                                                        live_control::Action::RecenterPill,
                                                    ));
                                                    if !highlights {
                                                        let _ = sender.try_send(Action::Live(
                                                            live_control::Action::ToggleHighlights,
                                                        ));
                                                    }
                                                }),
                                            )
                                            .into_any_element(),
                                        )
                                    }
                                    _ => None,
                                };
                                row.children(action)
                            }),
                    )
                    .child(page.id("settings-card").scene_probe("settings-card")),
            ),
        )
    }

    fn quota_interval_rows(
        &self,
        state: &State,
        interval_read: Option<&Read<crate::quota_interval::Interval>>,
        compact: bool,
        palette: ShellPalette,
    ) -> Div {
        let (status_label, value_label) = quota_interval::interval_summary(interval_read);
        let writable = state.page == Page::Settings
            && !state.backend_settings_busy
            && !state.backend_settings_review
            && matches!(interval_read, Some(Read::Ready(_)));
        let error_message = match interval_read {
            Some(Read::Failed(message)) => Some(view::safe_text(message)),
            _ => None,
        };
        let provider_count = match &state.usage {
            Read::Ready(report) => Read::Ready(
                report
                    .value
                    .rows
                    .iter()
                    .filter(|row| row.quota.is_some())
                    .count(),
            ),
            Read::Loading => Read::Loading,
            Read::Failed(message) => Read::Failed(message.clone()),
            Read::Unavailable => Read::Unavailable,
        };
        let mut choices: Vec<Choice> = Vec::new();
        let mut current_preset = None;
        for &(seconds, label) in crate::quota_interval::PRESETS {
            let selected = quota_interval::is_preset_selected(seconds, interval_read);
            let allowed = writable
                && interval_read.is_some_and(|current| {
                    crate::quota_interval::allows_local_change(
                        state.connection.mode,
                        current,
                        seconds,
                    )
                });
            if selected {
                current_preset = Some(label);
            }
            let tx = self.sender.clone();
            choices.push((
                format!("quota-interval-{seconds}"),
                label.to_owned(),
                selected,
                Rc::new(move || {
                    if allowed {
                        let _ = tx.try_send(Action::BackendSettingsChange(
                            ui::BackendSettingsChange::QuotaRefreshInterval(seconds),
                        ));
                    }
                }),
            ));
        }
        let presets = settings_pages::PrefMenu::new(
            "quota-interval-presets",
            "Refresh provider quotas",
            current_preset.map_or_else(|| value_label.to_string(), str::to_owned),
            choices,
            palette,
        );
        let mut group = column()
            .w_full()
            .child(settings_pages::pref_heading("Usage", false, palette))
            .child(settings_pages::pref_row(
                "Refresh provider quotas",
                format!("{status_label} · {value_label}"),
                compact,
                palette,
                presets,
            ));
        if let Some(message) = error_message {
            group = group.child(
                div()
                    .pb(px(10.))
                    .id("quota-interval-error")
                    .role(Role::Alert)
                    .text_size(px(14.))
                    .text_color(rgb(palette.danger_ink))
                    .child(message),
            );
        }
        let usage_sender = self.sender.clone();
        group
            .child(settings_pages::pref_link_row(
                "settings-models-usage".to_owned(),
                "Usage & limits",
                "Inspect spend and provider quotas.",
                "Usage & limits",
                compact,
                palette,
                Rc::new(move || {
                    let _ = usage_sender.try_send(Action::Intent(Intent::Show(Page::Usage)));
                }),
            ))
            .child(settings_pages::PrefMore::new(
                "settings-models-more",
                vec![
                    settings_pages::pref_row(
                "Quota-tracked providers",
                "Providers currently reporting quota telemetry.",
                compact,
                palette,
                div()
                    .font_family(MONO)
                    .text_size(px(14.))
                    .text_color(rgb(palette.secondary_ink))
                    .child(quota_interval::provider_count_label(&provider_count)),
            )
                    .into_any_element(),
                    div()
                        .pt(px(10.))
                        .text_size(px(13.))
                        .text_color(rgb(palette.secondary_ink))
                        .child(
                            "Configure provider_usage.refresh_interval_seconds (1–86400 s, default 300 s) in global config; Location reload applies changes without restart.",
                        )
                        .into_any_element(),
                ],
                palette,
            ))
    }

    pub(super) fn focus_updates(&mut self, window: &mut Window, cx: &mut App) {
        self.settings_page = 62;
        self.settings_list_open = false;
        if !self.updates_focus.is_focused(window) {
            window.focus(&self.updates_focus, cx);
            self.updates_anchor.scroll_to(window, cx);
        }
    }

    fn backend_settings_sections(&self, state: &State, palette: ShellPalette) -> BackendSections {
        use ui::BackendSettingsChange;
        let mut machine = column().gap(px(12.));
        if let Some(notice) = &state.backend_settings_notice {
            machine = machine.child(
                div()
                    .id("backend-settings-status")
                    .role(Role::Status)
                    .text_size(px(13.))
                    .text_color(rgb(palette.secondary_ink))
                    .child(view::safe_text(notice)),
            );
        }
        if state.backend_settings_busy {
            machine = machine.child(
                div()
                    .id("backend-settings-working")
                    .role(Role::Status)
                    .text_size(px(13.))
                    .text_color(rgb(palette.secondary_ink))
                    .child("Applying change…"),
            );
        }
        let sender = self.sender.clone();
        let refresh = div().flex().child(
            shell::text_action(
                gpui_view::action_button(
                    "refresh-backend-settings".into(),
                    "Refresh".into(),
                    "Refresh backend settings".into(),
                    None,
                    Rc::new(move || {
                        let _ = sender.try_send(Action::BackendSettingsRefresh);
                    }),
                ),
                palette,
            )
            .ml(px(-8.)),
        );

        let Some(current) = view::visible(&state.backend_settings, state.connection.revision())
            .filter(|settings| settings.source == self.system_source())
        else {
            return BackendSections {
                machine: machine
                    .child(hint(
                        view::unavailable(&state.backend_settings, "Backend settings"),
                        palette,
                    ))
                    .child(refresh),
                diagnostics: None,
                permissions: None,
                integrations: None,
            };
        };

        let enabled = !state.backend_settings_busy && !state.backend_settings_review;
        machine = match &current.keep_awake {
            Read::Ready(value) => {
                let summary = match (value.state.as_str(), value.manual) {
                    ("unsupported", _) => "Keep awake is unsupported on this machine.",
                    ("error", _) => "Keep awake is unavailable.",
                    (_, Some(true)) => "Manual keep awake is on.",
                    (_, Some(false)) => "Manual keep awake is off.",
                    (_, None) => "Keep awake is unavailable.",
                };
                let usable = value
                    .manual
                    .filter(|_| enabled && matches!(value.state.as_str(), "on" | "off"));
                let manual = value.manual.unwrap_or(false);
                let sender = self.sender.clone();
                let mut region = column().gap(px(4.)).child(settings_pages::pref_switch_row(
                    "manual-keep-awake".to_owned(),
                    "Keep machine awake",
                    "While this machine is connected.",
                    manual,
                    usable.is_some(),
                    self.appearance.compact,
                    palette,
                    Rc::new(move || {
                        let _ = sender.try_send(Action::BackendSettingsChange(
                            BackendSettingsChange::KeepAwake(!manual),
                        ));
                    }),
                ));
                region = region.child(caption(summary, palette));
                if let Some(message) = value.message.as_deref() {
                    region = region.child(caption(view::safe_text(message), palette));
                }
                if value.defer_hold == Some(true) {
                    region = region.child(caption(
                        "A Session deferral is keeping the machine awake.",
                        palette,
                    ));
                }
                machine.child(region)
            }
            Read::Failed(error) => machine.child(hint(view::safe_text(error), palette)),
            _ => machine,
        };
        machine = machine.child(refresh);

        let compact = self.appearance.compact;
        let mut diagnostics = column().w_full();
        diagnostics = match &current.telemetry {
            Read::Ready(consent) => {
                let status = match consent {
                    Some(true) => "Retention enabled on this machine.",
                    Some(false) => "Retention disabled on this machine.",
                    None => "Consent undecided.",
                };
                let mut actions = div().flex().flex_wrap().gap_2();
                if enabled {
                    for (allow, label) in [
                        (true, "Allow latency diagnostics"),
                        (false, "Do not allow latency diagnostics"),
                    ] {
                        if *consent != Some(allow) {
                            actions = actions.child(settings_pages::pref_option_button(
                                self.button(
                                    label,
                                    label,
                                    None,
                                    Action::BackendSettingsChange(
                                        BackendSettingsChange::Telemetry(allow),
                                    ),
                                ),
                                palette,
                            ));
                        }
                    }
                }
                diagnostics.child(settings_pages::PrefMore::new(
                    "settings-diagnostics-more",
                    vec![
                        settings_pages::pref_row(
                            "Latency diagnostics",
                            status,
                            compact,
                            palette,
                            actions,
                        )
                        .into_any_element(),
                    ],
                    palette,
                ))
            }
            Read::Failed(error) => diagnostics.child(hint(view::safe_text(error), palette)),
            _ => diagnostics,
        };
        match &current.samples {
            Read::Ready(samples) if samples.is_empty() => {
                diagnostics = diagnostics.child(settings_pages::pref_row(
                    "Latency samples",
                    "No latency samples reported.",
                    compact,
                    palette,
                    settings_pages::pref_value_badge(
                        "latency-samples-empty",
                        "0 samples",
                        palette.secondary_ink,
                        palette,
                    ),
                ));
            }
            Read::Ready(samples) => {
                diagnostics = diagnostics.child(settings_pages::pref_row(
                    "Latency samples",
                    format!("{} local samples recorded on this backend.", samples.len()),
                    compact,
                    palette,
                    settings_pages::pref_option_button(
                        self.button(
                            "toggle-latency-log",
                            format!(
                                "{} samples ({})",
                                if self.latency_log_open {
                                    "Hide"
                                } else {
                                    "Show"
                                },
                                samples.len()
                            ),
                            Some(self.latency_log_open),
                            Action::ToggleLatencyLog,
                        )
                        .scene_probe("toggle-latency-log"),
                        palette,
                    ),
                ));
                if self.latency_log_open {
                    let mut list = column()
                        .scene_probe("latency-samples")
                        .id("latency-samples")
                        .max_h(px(160.))
                        .overflow_y_scroll()
                        .pb(px(12.))
                        .gap(px(2.));
                    for sample in samples {
                        let kind = view::safe_text(&sample.kind);
                        list = list.child(
                            div()
                                .font_family(MONO)
                                .text_size(px(12.))
                                .text_color(rgb(palette.secondary_ink))
                                .child(sample.duration_ms.map_or_else(
                                    || kind.clone(),
                                    |ms| format!("{kind} · {ms:.1} ms"),
                                )),
                        );
                    }
                    diagnostics = diagnostics.child(list);
                }
            }
            Read::Failed(error) => {
                diagnostics = diagnostics.child(hint(view::safe_text(error), palette))
            }
            _ => {}
        }

        diagnostics = diagnostics.child(match &current.monitoring {
            Read::Ready(lines) => column()
                .w_full()
                .child(settings_pages::pref_row(
                    "Operational monitoring",
                    if lines.is_empty() {
                        "No operational monitoring entries reported.".to_owned()
                    } else {
                        format!(
                            "{} monitoring entries reported by this backend.",
                            lines.len()
                        )
                    },
                    compact,
                    palette,
                    settings_pages::pref_option_button(
                        self.button(
                            "toggle-monitoring",
                            if self.monitoring_open {
                                "Hide operational monitoring"
                            } else {
                                "Show operational monitoring"
                            },
                            Some(self.monitoring_open),
                            Action::ToggleMonitoring,
                        )
                        .scene_probe("toggle-monitoring"),
                        palette,
                    ),
                ))
                .when(self.monitoring_open, |section| {
                    section.child(
                        column()
                            .scene_probe("monitoring-log")
                            .id("monitoring-log")
                            .max_h(px(192.))
                            .overflow_y_scroll()
                            .pb(px(12.))
                            .gap(px(4.))
                            .children(
                                lines
                                    .iter()
                                    .map(|line| caption(view::safe_text(line), palette)),
                            ),
                    )
                }),
            Read::Failed(error) => column().child(hint(
                format!("Monitoring degraded: {}", view::safe_text(error)),
                palette,
            )),
            Read::Loading => column().child(caption("Monitoring loading…", palette)),
            Read::Unavailable => column().child(caption("Monitoring unavailable.", palette)),
        });
        let mut permissions = column().w_full();
        if state.chat.session.is_none() {
            let active_dir = self
                .draft
                .directory
                .as_deref()
                .filter(|dir| !dir.is_empty())
                .map_or_else(|| "Server default workspace".to_owned(), view::safe_text);
            permissions = permissions.child(settings_pages::pref_row(
                "Working folder",
                active_dir,
                compact,
                palette,
                settings_pages::pref_option_button(
                    self.button(
                        "permission-folder",
                        "Choose working folder",
                        None,
                        Action::ChooseFolder,
                    ),
                    palette,
                ),
            ));
        }
        permissions = match &current.saved_permissions {
            Read::Ready(items) if items.is_empty() => permissions.child(settings_pages::pref_row(
                "Saved rules",
                "No saved permissions.",
                compact,
                palette,
                settings_pages::pref_value_badge(
                    "saved-permissions-empty",
                    "None",
                    palette.secondary_ink,
                    palette,
                ),
            )),
            Read::Ready(items) => {
                for (index, item) in items.iter().enumerate() {
                    let action_text = view::safe_text(&item.action);
                    let resource_text = view::safe_text(&item.resource);
                    let control: AnyElement = if enabled {
                        settings_pages::pref_option_button(
                            self.button(
                                format!("permission-remove-{index}"),
                                "Remove saved permission",
                                None,
                                Action::BackendSettingsChange(
                                    BackendSettingsChange::RemovePermission(item.id.clone()),
                                ),
                            ),
                            palette,
                        )
                        .into_any_element()
                    } else {
                        settings_pages::pref_value_badge(
                            format!("permission-locked-{index}"),
                            "Saved",
                            palette.secondary_ink,
                            palette,
                        )
                        .into_any_element()
                    };
                    permissions = permissions.child(settings_pages::pref_row(
                        action_text,
                        resource_text,
                        compact,
                        palette,
                        control,
                    ));
                }
                permissions
            }
            Read::Failed(error) => permissions.child(hint(view::safe_text(error), palette)),
            _ => permissions,
        };

        BackendSections {
            machine,
            integrations: Some(self.integration_switches(&current.switches, enabled, palette)),
            diagnostics: Some(div().id("settings-diagnostics").w_full().child(
                settings_pages::PrefMore::new(
                    "settings-app-diagnostics-more",
                    vec![diagnostics.into_any_element()],
                    palette,
                ),
            )),
            permissions: (state.chat.session.is_none()
                || !matches!(&current.saved_permissions, Read::Ready(items) if items.is_empty()))
            .then(|| {
                flat_settings_section(
                    "settings-permissions",
                    "Saved permissions",
                    true,
                    palette,
                    permissions,
                )
            }),
        }
    }

    pub(super) fn sessions_panel(
        &mut self,
        state: &State,
        window: &mut Window,
        cx: &mut App,
        palette: ShellPalette,
    ) -> Div {
        let searchable = state.connection.revision().is_some()
            || matches!(state.connection.phase, ui::ConnectionPhase::Reconnecting);
        let search = searchable.then(|| {
            self.field(
                "sessions-search",
                "Search Sessions",
                "",
                Some(Action::Search),
                window,
                cx,
            )
        });
        let rail_search = Some(self.field(
            session_library::RAIL_SEARCH_FIELD,
            "Find a page",
            "",
            None,
            window,
            cx,
        ));
        let rail_query = self.field_text(session_library::RAIL_SEARCH_FIELD);
        let viewport_width = f32::from(window.viewport_size().width);
        session_library::render(session_library::LibraryInputs {
            state,
            filter: self.session_filter,
            pin_mode: self.pin_mode,
            sender: &self.sender,
            palette,
            search,
            rail_search,
            rail_query: &rail_query,
            draft_directory: self.draft.directory.as_deref(),
            viewport_width,
        })
    }

    pub(super) fn pages_rail(
        &mut self,
        current: usize,
        window: &mut Window,
        cx: &mut App,
        palette: ShellPalette,
    ) -> Option<AnyElement> {
        let search = self.field(
            session_library::RAIL_SEARCH_FIELD,
            "Find a page",
            "",
            None,
            window,
            cx,
        );
        let query = self.field_text(session_library::RAIL_SEARCH_FIELD);
        session_library::coordination_rail(
            search,
            &query,
            current,
            &self.sender,
            palette,
            window,
            cx,
        )
    }

    pub(super) fn dot_threads_panel(
        &mut self,
        state: &State,
        window: &mut Window,
        cx: &mut Context<Root>,
        palette: ShellPalette,
    ) -> Div {
        let mut panel = page_column(palette)
            .gap(px(16.))
            .child(div().pb_2().child(page_title("Dot threads", palette)));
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
                self.icon_button(
                    "overview-dot-threads-search",
                    "Search",
                    super::icons::Icon::Search,
                    palette,
                    Action::SearchDotThreads,
                )
            } else {
                unavailable_control(
                    "overview-dot-threads-search".into(),
                    "Search",
                    "Search",
                    palette,
                )
            };
            let refresh_btn = if connected {
                self.icon_button(
                    "overview-dot-threads-refresh",
                    "Refresh",
                    super::icons::Icon::Refresh,
                    palette,
                    Action::Intent(Intent::RefreshDotThreads),
                )
            } else {
                unavailable_control(
                    "overview-dot-threads-refresh".into(),
                    "Refresh",
                    "Refresh",
                    palette,
                )
            };
            panel = panel.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(field_frame(search_field, palette).max_w_full()),
                    )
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

    pub(super) fn apply_custom_model(&mut self) -> bool {
        self.apply_named_model(ui::ModelIdentity {
            id: self.field_text("custom-model-id").trim().to_owned(),
            provider_id: self.field_text("custom-model-provider").trim().to_owned(),
        })
    }

    pub(super) fn apply_named_model(&mut self, identity: ui::ModelIdentity) -> bool {
        let Some(revision) = self.state.connection.revision() else {
            return false;
        };
        let ui::ModelSource::Session(session_id) = self.model_source() else {
            self.notice = Some("Open a Session to use a custom model.".into());
            return false;
        };
        if identity.provider_id.is_empty() || identity.id.is_empty() {
            self.notice = Some("Enter the provider ID and the model ID.".into());
            return false;
        }
        self.write(Intent::SwitchModel {
            revision,
            session_id,
            choice: ui::ModelChoice {
                identity,
                profile: None,
                variant: None,
            },
        })
    }

    pub(super) fn apply_model(&mut self) -> bool {
        if self.model_profile_pending {
            return false;
        }
        let Some(revision) = self.state.connection.revision() else {
            return false;
        };
        let Some(identity) = self.model.clone() else {
            return false;
        };
        let choice = ui::ModelChoice {
            identity,
            profile: self.profile.clone(),
            variant: self.variant.clone(),
        };
        let source = self.model_source();
        if let ui::ModelSource::Session(session) = &source {
            if let Some(intent) = view::switch_model(&self.state, revision, session, choice) {
                return self.write(intent);
            } else {
                self.notice = Some("Refresh the model list and choose an available model.".into());
            }
        } else if !self.draft.locked()
            && view::visible(&self.state.models, Some(revision)).is_some_and(|catalog| {
                catalog.source == source && view::listed_choice(catalog, &choice)
            })
        {
            self.draft.model = Some((revision, self.draft.directory.clone(), choice));
            return true;
        }
        false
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

    pub(super) fn staged_model_choice(&self) -> Option<&ui::ModelChoice> {
        let Some((revision, directory, choice)) = self.draft.model.as_ref() else {
            return self.draft.kept_model();
        };
        (Some(*revision) == self.state.connection.revision() && directory == &self.draft.directory)
            .then_some(choice)
    }

    pub(super) fn model_prior<'a>(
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
        if command == InputCommand::Enter {
            let Some(row) = crate::model_picker::activation(&rows, self.model_cursor.as_ref())
            else {
                return;
            };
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

    pub(super) fn models_panel(
        &mut self,
        palette: ShellPalette,
        window: &mut Window,
        cx: &mut App,
    ) -> Div {
        let state = self.state.clone();
        let revision = state.connection.revision();
        let source = self.model_source();
        let Some(catalog) =
            view::visible(&state.models, revision).filter(|catalog| catalog.source == source)
        else {
            return column()
                .px(px(18.))
                .py_4()
                .text_color(rgb(palette.secondary_ink))
                .child(view::unavailable(&state.models, "Model catalog"));
        };
        let provider = |id: &str| {
            view::safe_text(management::provider_display_name(
                id,
                view::visible(&state.system, revision),
            ))
        };
        let identity = |model: &ui::ModelIdentity| {
            let name = catalog
                .items
                .iter()
                .find(|item| item.identity == *model)
                .map(|item| crate::model_picker::display_name(&catalog.items, item))
                .unwrap_or_else(|| model.id.clone());
            format!(
                "{} · {}",
                view::safe_text(&name),
                provider(&model.provider_id)
            )
        };
        let heading = |text: &str| {
            div()
                .flex_none()
                .px(px(18.))
                .pt(px(10.))
                .pb_1()
                .font_family(MONO)
                .text_size(px(10.5))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(palette.tertiary_ink))
                .child(text.to_uppercase())
        };
        let meta = |text: String| {
            div()
                .flex_none()
                .font_family(MONO)
                .text_size(px(12.))
                .text_color(rgb(palette.tertiary_ink))
                .child(text)
        };
        if self.custom_model {
            let provider_field = self.field(
                "custom-model-provider",
                "Provider ID",
                "",
                Some(Action::CustomModel(true)),
                window,
                cx,
            );
            let model_field = self.field(
                "custom-model-id",
                "Model ID",
                "",
                Some(Action::CustomModel(true)),
                window,
                cx,
            );
            return column()
                .px(px(18.))
                .py_4()
                .gap_3()
                .child(heading("Custom model"))
                .child(provider_field)
                .child(model_field)
                .child(secondary(
                    self.button(
                        "custom-model-apply",
                        "Use model",
                        None,
                        Action::CustomModel(true),
                    ),
                    palette,
                ))
                .when(!catalog.configured.is_empty(), |form| {
                    form.child(heading("Configured in providers")).children(
                        catalog.configured.iter().enumerate().map(|(index, model)| {
                            secondary(
                                self.button(
                                    format!("custom-model-configured-{index}"),
                                    format!("{}/{}", model.provider_id, model.id),
                                    None,
                                    Action::ConfiguredModel(model.clone()),
                                ),
                                palette,
                            )
                        }),
                    )
                });
        }
        let field = self
            .model
            .is_none()
            .then(|| self.field("model-search", "Search models", "", None, window, cx));
        let prior = self.model_prior(catalog);
        let mut facts = Vec::new();
        if let Some(current) = &catalog.current {
            facts.push(format!("current {}", identity(&current.identity)));
        }
        if let Some(default) = &catalog.default {
            let label = match source {
                ui::ModelSource::Session(_) => "backend default",
                ui::ModelSource::Directory(_) => "new chat default",
            };
            facts.push(format!("{label} {}", identity(&default.identity)));
        }
        let staged = self
            .staged_model_choice()
            .filter(|_| matches!(source, ui::ModelSource::Directory(_)))
            .cloned();
        if let Some(choice) = &staged {
            let variant = choice.variant.as_deref().map_or(String::new(), |value| {
                format!(" {}", view::safe_text(value))
            });
            facts.push(format!("new chat {}{variant}", identity(&choice.identity)));
        }
        let auto = Some({
            let new_chat = matches!(source, ui::ModelSource::Directory(_));
            let active = if new_chat {
                self.staged_model_choice().is_none()
            } else {
                catalog.current.is_none()
            };
            let using = self
                .footer_facts()
                .model
                .filter(|_| active)
                .unwrap_or_else(|| "Auto".into());
            secondary(
                self.button(
                    "auto-model",
                    using,
                    Some(active),
                    if new_chat {
                        Action::DefaultModel
                    } else {
                        Action::AutoModel
                    },
                ),
                palette,
            )
        });
        let facts = (!facts.is_empty() || auto.is_some()).then(|| {
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_x_3()
                .px(px(18.))
                .py_2()
                .border_b_1()
                .border_color(rgb(palette.divider))
                .font_family(MONO)
                .text_size(px(11.5))
                .text_color(rgb(palette.tertiary_ink))
                .when_some(auto, |line, auto| line.child(auto))
                .child(facts.join("  ·  "))
        });
        if let Some(field) = field {
            let profile = prior
                .and_then(|(_, profile, _)| profile)
                .map(view::safe_text);
            let search = div()
                .flex()
                .flex_none()
                .items_center()
                .gap(px(10.))
                .px(px(18.))
                .py(px(14.))
                .bg(rgb(palette.chrome))
                .border_b_1()
                .border_color(rgb(palette.divider))
                .child(icons::icon(icons::Icon::Search, 16., palette.secondary_ink))
                .child(div().flex_1().min_w_0().text_size(px(15.)).child(field))
                .when_some(profile, |row, profile| {
                    row.child(
                        div()
                            .flex()
                            .flex_none()
                            .gap_2()
                            .font_family(MONO)
                            .text_size(px(12.))
                            .child(
                                div()
                                    .text_color(rgb(palette.tertiary_ink))
                                    .child("profile:"),
                            )
                            .child(
                                div()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(palette.ink))
                                    .child(profile),
                            ),
                    )
                });
            let query = self.field_text("model-search");
            let rows = crate::model_picker::rows(&catalog.items, self.recent_models(), &query);
            let mut list = div()
                .id("model-options")
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .min_w_0()
                .pb_2()
                .overflow_y_scroll()
                .track_scroll(&self.model_scroll);
            let mut section = None;
            let mut providers = Vec::new();
            let mut seen = std::collections::HashSet::new();
            for row in &rows {
                let recent = row.recent.is_some();
                if section != Some(recent) {
                    if section.is_some() {
                        list = list.child(
                            div()
                                .flex_none()
                                .h(px(1.))
                                .my(px(6.))
                                .bg(rgb(palette.divider)),
                        );
                    }
                    list = list.child(heading(if recent { "Recent" } else { "All Models" }));
                    section = Some(recent);
                }
                let item = row.item;
                let choice = crate::model_picker::choose(&catalog.items, item, prior, row.recent);
                let context = crate::model_picker::context(item, choice.profile.as_deref());
                let context =
                    (context != "Context unavailable").then(|| context.replace(" tokens", " ctx"));
                let speed = item.speed.as_ref().map(|speed| match speed.tier {
                    ui::SpeedTier::Fast => "fast",
                    ui::SpeedTier::Ultrafast => "ultrafast",
                });
                let efforts = view::variants(item, choice.profile.as_deref())
                    .filter(|values| !values.is_empty())
                    .map(|values| match (values.first(), values.last()) {
                        (Some(first), Some(last)) if first != last => {
                            format!("{}–{}", view::safe_text(first), view::safe_text(last))
                        }
                        _ => view::safe_text(&values[0]),
                    });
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
                let display =
                    view::safe_text(&crate::model_picker::display_name(&catalog.items, item));
                let family = view::safe_text(crate::model_picker::family(item));
                let owner = provider(&item.identity.provider_id);
                let profile = row.recent.and_then(|recent| recent.profile.as_deref());
                let mut detail = format!("· {owner}");
                if let Some(profile) = profile {
                    detail = format!("{detail} · {}", view::safe_text(profile));
                }
                let named = if recent {
                    format!("{owner} / {display} · {family}")
                } else {
                    format!("{display} · {family}")
                };
                let named = match profile {
                    Some(profile) => format!("{named} · {}", view::safe_text(profile)),
                    None => named,
                };
                let accessible = if recent {
                    named
                } else {
                    format!("{} · {named}", view::safe_text(&item.identity.provider_id))
                };
                let specs = [speed.map(str::to_owned), context]
                    .into_iter()
                    .flatten()
                    .collect::<Vec<_>>()
                    .join(" · ");
                let current_effort = selected
                    .then(|| prior.and_then(|(_, _, variant)| variant))
                    .flatten()
                    .map(view::safe_text);
                let sender = self.sender.clone();
                let anchor = (!recent && seen.insert(&item.identity.provider_id)).then(|| {
                    let anchor = gpui::ScrollAnchor::for_handle(self.model_scroll.clone());
                    providers.push(index_link(
                        format!("model-provider-{}", seen.len()),
                        owner.clone(),
                        anchor.clone(),
                        palette,
                    ));
                    anchor
                });
                list = list.child(
                    gpui_view::action_button_with_body(
                        format!("model-{key:?}"),
                        div()
                            .flex()
                            .items_center()
                            .gap_3()
                            .w_full()
                            .min_w_0()
                            .child(
                                div()
                                    .flex()
                                    .flex_1()
                                    .items_baseline()
                                    .gap_2()
                                    .min_w_0()
                                    .child(
                                        div()
                                            .min_w_0()
                                            .truncate()
                                            .text_size(px(15.))
                                            .font_weight(if selected {
                                                FontWeight::SEMIBOLD
                                            } else {
                                                FontWeight::MEDIUM
                                            })
                                            .text_color(rgb(palette.ink))
                                            .child(display),
                                    )
                                    .child(
                                        div()
                                            .min_w_0()
                                            .truncate()
                                            .text_size(px(13.))
                                            .text_color(rgb(palette.tertiary_ink))
                                            .child(detail),
                                    ),
                            )
                            .when_some(efforts.filter(|_| !selected), |row, efforts| {
                                row.child(meta(efforts))
                            })
                            .when(!specs.is_empty(), |row| row.child(meta(specs)))
                            .when_some(current_effort, |row, effort| {
                                row.child(
                                    div()
                                        .flex_none()
                                        .font_family(MONO)
                                        .text_size(px(12.))
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(rgb(palette.current_ink))
                                        .child(effort),
                                )
                            }),
                        accessible,
                        Some(selected),
                        Rc::new(move || {
                            let _ = sender.try_send(Action::Model(choice.clone()));
                        }),
                    )
                    .flex_none()
                    .anchor_scroll(anchor)
                    .tab_stop(false)
                    .w_full()
                    .min_h(px(40.))
                    .pl(px(if cursor { 15. } else { 18. }))
                    .pr(px(18.))
                    .py_1()
                    .rounded_none()
                    .font_weight(FontWeight::NORMAL)
                    .when(cursor, |row| {
                        row.bg(rgb(palette.selected))
                            .border_l(px(3.))
                            .border_color(rgb(palette.accent_graphic))
                    })
                    .when(!cursor, |row| {
                        row.hover(move |style| crate::gpui_host::shell::raise(style, palette))
                    }),
                );
            }
            if rows.is_empty() {
                list = list.child(
                    div()
                        .px(px(18.))
                        .py_4()
                        .text_color(rgb(palette.secondary_ink))
                        .child("No matching models."),
                );
            }
            return column()
                .flex_1()
                .min_h_0()
                .child(search)
                .children(facts)
                .child(
                    div()
                        .flex()
                        .flex_1()
                        .min_h_0()
                        .min_w_0()
                        .when(
                            !seen.is_empty() && window.viewport_size().width >= px(880.),
                            |columns| {
                                columns.child(
                                    section_index("model-providers", "Providers", palette)
                                        .children(providers),
                                )
                            },
                        )
                        .child(list),
                );
        }
        let Some(item) = catalog
            .items
            .iter()
            .find(|item| self.model.as_ref() == Some(&item.identity))
        else {
            return column().children(facts);
        };
        let option_row = |label: &str| {
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_x_4()
                .gap_y_1()
                .px(px(18.))
                .py_2()
                .child(
                    div()
                        .w(px(64.))
                        .flex_none()
                        .font_family(MONO)
                        .text_size(px(12.))
                        .text_color(rgb(palette.tertiary_ink))
                        .child(format!("{label}:")),
                )
        };
        let option = |button: Stateful<Div>, active: bool| choice(button, active, palette).px_0();
        let mut panel = column()
            .pb_3()
            .child(
                div()
                    .flex()
                    .items_baseline()
                    .gap_3()
                    .px(px(18.))
                    .py(px(14.))
                    .border_b_1()
                    .border_color(rgb(palette.divider))
                    .child(
                        secondary(
                            self.button("back-to-models", "‹ Models", None, Action::BackToModels),
                            palette,
                        )
                        .ml(px(-8.))
                        .aria_label("Back to models")
                        .track_focus(&self.model_stage_focus),
                    )
                    .child(
                        div()
                            .text_size(px(15.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(palette.ink))
                            .child(view::safe_text(&crate::model_picker::display_name(
                                &catalog.items,
                                item,
                            ))),
                    )
                    .child(
                        div()
                            .text_size(px(13.))
                            .text_color(rgb(palette.tertiary_ink))
                            .child(format!("· {}", provider(&item.identity.provider_id))),
                    ),
            )
            .children(facts);
        let mut speeds = crate::model_picker::speeds(
            &catalog.items,
            item,
            self.profile.as_deref(),
            self.variant.as_deref(),
        )
        .peekable();
        if speeds.peek().is_some() {
            let mut row = option_row("speed");
            for (label, active, choice) in speeds {
                row = row.child(option(
                    self.button(
                        format!("speed-{}", choice.identity.id),
                        label,
                        Some(active),
                        Action::ModelSpeed(choice),
                    ),
                    active,
                ));
            }
            panel = panel.child(row);
        }
        if self.model_profile_pending || usize::from(item.enabled) + item.profiles.len() > 1 {
            let mut row = option_row("profile");
            if let Some(profile) = &self.profile
                && !item.profiles.iter().any(|item| &item.name == profile)
            {
                row = row.child(
                    div()
                        .text_size(px(12.))
                        .text_color(rgb(palette.danger_ink))
                        .child(format!("{} (unavailable)", view::safe_text(profile))),
                );
            }
            if item.enabled {
                row = row.child(option(
                    self.button(
                        "no-profile",
                        "Use provider default",
                        Some(self.profile.is_none()),
                        Action::Profile(None),
                    ),
                    self.profile.is_none(),
                ));
            }
            for (index, profile) in item.profiles.iter().enumerate() {
                let active = self.profile.as_ref() == Some(&profile.name);
                row = row.child(option(
                    self.button(
                        format!("profile-{index}"),
                        view::safe_text(&profile.name),
                        Some(active),
                        Action::Profile(Some(profile.name.clone())),
                    ),
                    active,
                ));
            }
            panel = panel.child(row);
        }
        if let Some(variants) =
            view::variants(item, self.profile.as_deref()).filter(|values| !values.is_empty())
        {
            let stops = (!item.variant_only())
                .then_some(None)
                .into_iter()
                .chain(variants.into_iter().map(Some))
                .collect();
            panel = panel.child(option_row("effort").child(effort_slider(
                stops,
                self.variant.as_deref(),
                self.sender.clone(),
                palette,
                window,
                cx,
            )));
        }
        let choice = ui::ModelChoice {
            identity: item.identity.clone(),
            profile: self.profile.clone(),
            variant: self.variant.clone(),
        };
        let mut note = None;
        let (label, enabled) = match &source {
            ui::ModelSource::Session(session) => {
                if catalog.running || state.chat.session.as_ref().is_some_and(|row| row.running) {
                    note = Some("Applies after the current step.");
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
        if self.model_profile_pending {
            note = Some("Choose a profile to continue.");
        }
        panel.child(
            div()
                .flex()
                .items_center()
                .gap_4()
                .px(px(18.))
                .pt_2()
                .child(if enabled && !self.model_profile_pending {
                    primary(
                        self.button("apply-model", label, None, Action::ApplyModel)
                            .scene_probe("apply-model"),
                        palette,
                    )
                    .ml(px(-8.))
                    .into_any_element()
                } else {
                    div()
                        .text_color(rgb(palette.tertiary_ink))
                        .child(disabled(label))
                        .into_any_element()
                })
                .when_some(note, |row, note| row.child(caption(note, palette))),
        )
    }

    fn system_change_button(
        &self,
        revision: u64,
        source: &ui::ModelSource,
        control: management::Control,
        palette: ShellPalette,
    ) -> AnyElement {
        if !control.enabled {
            return unavailable_control(
                format!("disabled-{}", control.label),
                &control.label,
                &control.label,
                palette,
            )
            .into_any_element();
        }
        let id = if matches!(&control.change, ui::SystemChange::RemoteSet(_)) {
            "remote-connection".to_owned()
        } else {
            control.label.clone()
        };
        secondary(
            self.button(
                id,
                control.label,
                None,
                Action::SystemChange(revision, source.clone(), control.change),
            ),
            palette,
        )
        .into_any_element()
    }

    pub(super) fn system_index(
        &self,
        tab: management::Tab,
        palette: ShellPalette,
    ) -> Stateful<Div> {
        section_index("system-tabs", "System tools", palette).children(management::Tab::ALL.map(
            |item| {
                self.button(
                    item.label(),
                    item.label(),
                    Some(item == tab),
                    Action::System(item),
                )
                .flex_none()
                .py_2()
                .text_size(px(13.))
                .when(item == tab, |row| {
                    row.bg(rgb(palette.selected))
                        .border_l_2()
                        .border_color(rgb(palette.accent_graphic))
                        .text_color(rgb(palette.current_ink))
                })
                .hover(move |style| crate::gpui_host::shell::raise(style, palette))
            },
        ))
    }

    pub(super) fn system_panel(
        &mut self,
        tab: management::Tab,
        window: &mut Window,
        cx: &mut App,
    ) -> Div {
        let state = self.state.clone();
        let dark = matches!(
            window.appearance(),
            WindowAppearance::Dark | WindowAppearance::VibrantDark
        );
        let palette = self.appearance.palette(dark);
        let providers = tab == management::Tab::Providers;
        let heading = tab.page();
        let status = |id: String, text: String| {
            div()
                .id(id)
                .role(Role::Status)
                .text_size(px(13.))
                .line_height(px(20.))
                .text_color(rgb(palette.secondary_ink))
                .child(text)
        };
        let mut panel = page_column(palette)
            .gap(px(16.))
            .when(providers, |panel| panel.max_w(px(928.)))
            .child(
                div()
                    .flex()
                    .items_end()
                    .justify_between()
                    .gap_3()
                    .child(page_head(
                        &format!("{heading} · {}", tab.label()),
                        heading,
                        palette,
                    ))
                    .child(
                        self.icon_button(
                            "close-system",
                            "Close system tools",
                            super::icons::Icon::Close,
                            palette,
                            Action::CloseSystem,
                        )
                        .track_focus(&self.system_close_focus),
                    ),
            );
        if window.viewport_size().width < px(1100.) {
            let tabs = segmented("system-tabs", "System tools").children(management::Tab::ALL.map(
                |item| {
                    segment(
                        self.button(
                            item.label(),
                            item.label(),
                            Some(item == tab),
                            Action::System(item),
                        ),
                        item == tab,
                        palette,
                    )
                },
            ));
            panel = panel.child(tabs);
        }
        panel = panel.when(!providers, |panel| {
            if state.system_busy
                || (tab == management::Tab::RemotePairing && state.remote_pending.is_some())
            {
                panel.child(div().flex().child(unavailable_control(
                    "disabled-Refresh status".into(),
                    "Refresh status",
                    "Refresh status",
                    palette,
                )))
            } else {
                panel.child(div().flex().child(self.icon_button(
                    "refresh-system",
                    "Refresh status",
                    super::icons::Icon::Refresh,
                    palette,
                    Action::RefreshSystem(tab),
                )))
            }
        });
        if tab.service().is_some() && state.chat.session.is_none() {
            panel = panel.child(div().flex().child(secondary(
                self.button(
                    "service-folder",
                    "Choose working folder",
                    None,
                    Action::ChooseFolder,
                ),
                palette,
            )));
        }
        let Some((revision, system)) = state.connection.revision().and_then(|revision| {
            view::visible(&state.system, Some(revision))
                .filter(|system| system.source == self.system_source())
                .map(|system| (revision, system))
        }) else {
            if providers {
                panel = panel.child(self.provider_forms(None, window, cx));
            }
            panel = panel.child(hint(view::unavailable(&state.system, heading), palette));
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
            panel = panel.child(status(format!("system-notice-{index}"), note));
        }
        if tab.service().is_some() {
            if let Some(notice) = &state.service_notice {
                panel = panel.child(status("service-status".into(), view::safe_text(notice)));
            }
            if state.system_busy {
                panel = panel.child(status(
                    "service-working".into(),
                    "Applying service action…".into(),
                ));
            }
            panel = match tab {
                management::Tab::Providers => {
                    panel.child(self.provider_forms(Some(system), window, cx))
                }
                management::Tab::Mcp => panel.child(self.mcp_forms(system, window, cx)),
                _ => panel,
            };
        }
        let conflict_page = self.screen_index.decision == Some(95);
        if conflict_page {
            panel = page_column(palette)
                .gap(px(16.))
                .child(screen_index::v3_head(
                    "Decisions & recovery",
                    "Skill conflict",
                    palette,
                ));
        }
        if tab == management::Tab::AgentsSkills {
            if state.chat.selected_session.is_none() {
                panel = panel.child(hint("Open a Session to compare active skills.", palette));
            } else if system.sections.contains_key("Session skills") && body.controls.is_empty() {
                panel = panel.child(hint("No active skills conflict in this Session.", palette));
            } else {
                panel = panel.child(self.skill_conflict_cards(
                    revision,
                    system,
                    &body.controls,
                    palette,
                ));
            }
        }
        if conflict_page {
            return panel;
        }
        let mut controls = body
            .controls
            .into_iter()
            .filter(|control| {
                !matches!(
                    control.change,
                    ui::SystemChange::ResolveSkillConflict { .. }
                )
            })
            .peekable();
        if tab == management::Tab::Dots {
            let mut access = div().flex().flex_wrap().gap_2();
            while let Some(control) = controls
                .next_if(|control| matches!(control.change, ui::SystemChange::DotsAccess(_)))
            {
                access = access.child(self.system_change_button(
                    revision,
                    &system.source,
                    control,
                    palette,
                ));
            }
            panel = panel.child(access);
            if state.system_busy {
                panel = panel.child(status(
                    "dots-working".into(),
                    "Applying Dots change…".into(),
                ));
            }
        }
        let mut facts = Vec::new();
        if tab == management::Tab::Dots {
            for (label, value) in management::dots_status_rows(system) {
                facts.push(fact_row(label, view::safe_text(&value), palette));
            }
        }
        for row in body.rows {
            if tab == management::Tab::Dots
                || matches!(row.title.as_str(), "Providers" | "MCP servers")
            {
                continue;
            }
            facts.push(fact_row(
                &view::safe_text(&row.title),
                if row.title == "Pairing" && issued_pairing.is_none() {
                    management::NO_PAIRING.to_owned()
                } else {
                    row_summary(&row.details)
                },
                palette,
            ));
        }
        if !facts.is_empty() {
            panel = panel.child(
                paper(palette)
                    .id("system-facts")
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .pb_2()
                            .child(
                                div()
                                    .font_family(crate::fonts::SANS_FAMILY)
                                    .text_size(px(17.))
                                    .text_color(rgb(palette.ink))
                                    .child(tab.label()),
                            )
                            .child(
                                div()
                                    .font_family(MONO)
                                    .text_size(px(11.))
                                    .text_color(rgb(palette.tertiary_ink))
                                    .child(if facts.len() == 1 {
                                        "1 ITEM".to_owned()
                                    } else {
                                        format!("{} ITEMS", facts.len())
                                    }),
                            ),
                    )
                    .children(facts),
            );
        }
        let mut actions = div().flex().flex_wrap().items_center().gap_2();
        for control in controls {
            if control.enabled
                && matches!(
                    &control.change,
                    ui::SystemChange::IsolatedBrowserStart { .. }
                )
            {
                panel = panel.child(hint("Browser URL", palette)).child(field_frame(
                    self.field("browser-url", "Isolated browser URL", "", None, window, cx),
                    palette,
                ));
            }
            actions = actions.child(self.system_change_button(
                revision,
                &system.source,
                control,
                palette,
            ));
        }
        panel = panel.child(actions);
        if matches!(
            tab,
            management::Tab::Browser | management::Tab::RemotePairing
        ) && issued_pairing.is_some_and(|pairing| !pairing.active_at(management::now_ms()))
        {
            panel = panel.child(status(
                "pairing-expired".into(),
                "Pair again to issue a new secret.".into(),
            ));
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
                .child(
                    div()
                        .px_3()
                        .py_2()
                        .rounded(px(8.))
                        .border_1()
                        .border_color(rgb(palette.field_edge))
                        .bg(rgb(palette.recess))
                        .font_family(MONO)
                        .text_size(px(13.))
                        .text_color(rgb(palette.ink))
                        .child(if revealed {
                            view::safe_text(&pairing.secret)
                        } else {
                            "••••••••••••••••".into()
                        }),
                )
                .child(caption(
                    format!(
                        "Expires {}",
                        crate::usage::utc_timestamp(pairing.expires_at)
                    ),
                    palette,
                ))
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap_2()
                        .child(secondary(
                            self.button(
                                "show-pairing",
                                if revealed {
                                    "Hide pairing secret"
                                } else {
                                    "Reveal pairing secret"
                                },
                                Some(revealed),
                                Action::Pairing(
                                    revision,
                                    system.source.clone(),
                                    pairing.clone(),
                                    false,
                                ),
                            ),
                            palette,
                        ))
                        .child(secondary(
                            self.button(
                                "copy-pairing",
                                "Copy pairing secret",
                                None,
                                Action::Pairing(
                                    revision,
                                    system.source.clone(),
                                    pairing.clone(),
                                    true,
                                ),
                            ),
                            palette,
                        )),
                );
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
                        .text_size(px(13.))
                        .text_color(rgb(if role == Role::Alert {
                            palette.danger_ink
                        } else {
                            palette.secondary_ink
                        }))
                        .child(feedback.label()),
                );
            }
        }
        panel
    }
}

fn dot_threads_panel_view(
    state: &State,
    sender: &Sender<Action>,
    palette: ShellPalette,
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
        .gap(px(16.));
    let Some((_, actionable_revision)) =
        view::displayable_at(&state.dot_threads, &state.connection)
    else {
        if state.connection.revision().is_none() {
            return panel.child(hint(
                "Dot threads unavailable. Connect to a backend first.",
                palette,
            ));
        }
        return panel.child(hint(
            view::unavailable(&state.dot_threads, "Dot threads"),
            palette,
        ));
    };
    let groups = view::displayable_grouped_dot_threads(state);
    if groups.is_empty() {
        let message = if state.dot_threads_search.trim().is_empty() {
            "No Dot threads yet."
        } else {
            "No Dot threads match your search."
        };
        return panel.child(hint(message, palette));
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
                    .px_2()
                    .child(caps(&format!("{heading} · {}", threads.len()), palette)),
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
            }
            .p_0()
            .min_w_0()
            .text_size(px(14.))
            .font_weight(FontWeight::MEDIUM)
            .text_color(rgb(palette.ink));
            let mut row = div()
                .flex()
                .items_center()
                .flex_wrap()
                .gap_2()
                .px_3()
                .py_2()
                .min_h(px(48.))
                .rounded(px(6.))
                .when(selected, |row| {
                    row.bg(rgb(palette.hover))
                        .border_l(px(3.))
                        .border_color(rgb(palette.accent_graphic))
                })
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
            row = row
                .child(div().flex_1())
                .child(ghost(pin_control, palette).font_weight(FontWeight::MEDIUM))
                .child(ghost(archive_control, palette).font_weight(FontWeight::MEDIUM));
            group = group.child(row);
        }
        panel = panel.child(group);
    }
    panel
}

fn desktop_update_panel(
    updates: &ui::DesktopUpdates,
    phase: &ui::ConnectionPhase,
    (relaunch_blocked, relaunch_attempted): (bool, bool),
    focus: &FocusHandle,
    sender: Sender<Action>,
    palette: ShellPalette,
) -> Div {
    let checking = updates.checking;
    let blocked = checking || updates.installing || updates.installed.is_some();
    let check = sender.clone();
    let action = |id: &'static str, text: &'static str, activate: Rc<dyn Fn()>| {
        secondary(
            gpui_view::action_button(id.into(), text.into(), text.into(), None, activate),
            palette,
        )
    };
    let mut panel = column()
        .gap(px(12.))
        .child(hint(
            format!(
                "Current Desktop version {}",
                crate::application::APP_VERSION
            ),
            palette,
        ))
        .child(
            div().flex().child(
                action(
                    "check-for-desktop-updates",
                    "Check for updates",
                    Rc::new(move || {
                        if !blocked {
                            let _ = check.try_send(Action::Intent(Intent::CheckForUpdates));
                        }
                    }),
                )
                .track_focus(focus)
                .when(blocked, |button| {
                    button
                        .opacity(0.55)
                        .aria_description("Unavailable during an update")
                }),
            ),
        );
    if let Some(release) = &updates.latest {
        let status = if release.available {
            format!("Desktop, terminal and runtime · v{}", release.version)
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
                .flex()
                .items_center()
                .gap_2()
                .child(state_text(
                    status,
                    if release.available {
                        Tone::Accent
                    } else {
                        Tone::Neutral
                    },
                    palette,
                )),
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
                    .text_size(px(13.))
                    .text_color(rgb(palette.secondary_ink))
                    .child(gpui_view::said(format!(
                        "Installed v{}. {detail}",
                        release.version
                    ))),
            );
            if !relaunch_blocked && !relaunch_attempted {
                let restart = sender.clone();
                panel = panel.child(div().flex().child(primary(
                    gpui_view::action_button(
                        "finish-desktop-update".into(),
                        "Restart Desktop".into(),
                        "Restart Desktop".into(),
                        None,
                        Rc::new(move || {
                            let _ = restart.try_send(Action::FinishDesktopUpdate);
                        }),
                    ),
                    palette,
                )));
            }
        } else if updates.installing {
            panel = panel.child(
                div()
                    .id("desktop-update-installing")
                    .role(Role::Status)
                    .text_size(px(13.))
                    .text_color(rgb(palette.secondary_ink))
                    .child(gpui_view::said(
                        "Verifying and installing Desktop, terminal and runtime…",
                    )),
            );
        } else if let Some(reason) = updates.install_blocker(phase) {
            panel = panel.child(hint(reason, palette));
            if release.desktop_artifacts_listed
                && crate::updates::supported()
                && !matches!(phase, ui::ConnectionPhase::Idle)
            {
                let disconnect = sender.clone();
                panel = panel.child(div().flex().child(secondary(
                    gpui_view::action_button(
                        "update-disconnect".into(),
                        "Disconnect backend".into(),
                        "Disconnect backend to install the update".into(),
                        None,
                        Rc::new(move || {
                            let _ = disconnect.try_send(Action::Intent(Intent::Disconnect));
                        }),
                    ),
                    palette,
                )));
            }
        } else if release.available && !checking && relaunch_blocked {
            panel = panel.child(hint(
                "Finish or stash unsaved work before installing the update.",
                palette,
            ));
        } else if release.available && !checking {
            let install = sender.clone();
            let version = release.version.clone();
            panel = panel.child(div().flex().child(primary(
                gpui_view::action_button(
                    "install-desktop-update".into(),
                    "Install update".into(),
                    "Install update".into(),
                    None,
                    Rc::new(move || {
                        let _ = install.try_send(Action::Intent(Intent::InstallDesktopUpdate(
                            version.clone(),
                        )));
                    }),
                ),
                palette,
            )));
        }
        if !release.notes.is_empty() {
            panel = panel.child(hint(view::safe_text(&release.notes), palette));
        }
        panel = panel.child(div().flex().child(ghost(
            gpui_view::action_button(
                "desktop-release-page".into(),
                "Release notes".into(),
                "Release notes".into(),
                None,
                Rc::new(move || {
                    let _ = sender.try_send(Action::OpenDesktopRelease);
                }),
            ),
            palette,
        )));
    } else if !checking && updates.error.is_none() {
        panel = panel.child(hint("Not checked yet", palette));
    }
    if checking {
        panel = panel.child(
            div()
                .id("desktop-update-checking")
                .role(Role::Status)
                .text_size(px(13.))
                .text_color(rgb(palette.secondary_ink))
                .child("Checking for updates…"),
        );
    }
    if let Some(error) = &updates.error {
        panel = panel.child(
            div()
                .id("desktop-update-error")
                .debug_selector(|| "desktop-update-error".into())
                .role(Role::Alert)
                .text_size(px(13.))
                .text_color(rgb(palette.danger_ink))
                .child(gpui_view::said(view::safe_text(error))),
        );
    }
    panel
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum VoiceCard {
    Setup,
    Play,
    Stop,
}

fn voice_card(missing: bool, playing: bool) -> VoiceCard {
    if playing {
        VoiceCard::Stop
    } else if missing {
        VoiceCard::Setup
    } else {
        VoiceCard::Play
    }
}

fn attention_choices(
    attention: preferences::Attention,
    sender: Sender<Action>,
    compact: bool,
    palette: ShellPalette,
) -> Div {
    use preferences::AttentionCue;
    let choice = |id: &'static str,
                  text: &'static str,
                  label: &'static str,
                  next: preferences::Attention| {
        let selected = attention == next;
        let tx = sender.clone();
        settings_pages::pref_segment_button(
            gpui_view::action_button(
                id.into(),
                text.into(),
                label.into(),
                Some(selected),
                Rc::new(move || {
                    let _ = tx.try_send(Action::Attention(next));
                }),
            )
            .role(Role::RadioButton),
            selected,
            palette,
        )
    };
    let sounds = settings_pages::pref_segmented_group(
        "settings-attention-cue",
        Role::RadioGroup,
        "Audio cue",
        244.,
        palette,
    )
    .children(
        [
            ("attention-event", "Event", AttentionCue::Event),
            ("attention-glass", "Glass", AttentionCue::Glass),
            ("attention-felt", "Felt", AttentionCue::Felt),
        ]
        .map(|(id, label, cue)| {
            choice(
                id,
                label,
                label,
                preferences::Attention { cue, ..attention },
            )
        }),
    );
    let details = settings_pages::pref_segmented_group(
        "settings-attention-content",
        Role::RadioGroup,
        "Notification content",
        272.,
        palette,
    )
    .child(choice(
        "attention-private",
        "Status only",
        "Status only",
        preferences::Attention {
            show_session_title: false,
            ..attention
        },
    ))
    .child(choice(
        "attention-title",
        "Title + status",
        "Session title and status",
        preferences::Attention {
            show_session_title: true,
            ..attention
        },
    ));
    column()
        .gap(px(0.))
        .w_full()
        .child(settings_pages::pref_row(
            "Audio cue",
            "Event uses a distinct sound for each alert.",
            compact,
            palette,
            sounds,
        ))
        .child(settings_pages::pref_row(
            "Notification content",
            "Content visible on your lock screen.",
            compact,
            palette,
            details,
        ))
}

fn attention_volume_controls(
    attention: preferences::Attention,
    sender: Sender<Action>,
    palette: ShellPalette,
) -> Div {
    let volume = (attention.volume * 100.).round().clamp(0., 100.) as u8;
    let mut presets = settings_pages::pref_segmented_group(
        "attention-volume",
        Role::Group,
        "Sound volume",
        220.,
        palette,
    );
    for step in settings_pages::PREF_VOLUME_PRESETS {
        let tx = sender.clone();
        let selected = volume == step;
        presets = presets.child(settings_pages::pref_segment_button(
            gpui_view::action_button(
                format!("volume-{step}"),
                format!("{step}%"),
                format!("{step}%"),
                Some(selected),
                Rc::new(move || {
                    let _ = tx.try_send(Action::Attention(preferences::Attention {
                        volume: f64::from(step) / 100.,
                        ..attention
                    }));
                }),
            ),
            selected,
            palette,
        ));
    }
    let down_step = volume.saturating_sub(5);
    let up_step = volume.saturating_add(5).min(100);
    let down_tx = sender.clone();
    let up_tx = sender;
    div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(8.))
        .child(settings_pages::pref_option_button(
            gpui_view::action_button(
                "volume-down".to_owned(),
                "−".to_owned(),
                "Decrease volume 5%".to_owned(),
                None,
                Rc::new(move || {
                    let _ = down_tx.try_send(Action::Attention(preferences::Attention {
                        volume: f64::from(down_step) / 100.,
                        ..attention
                    }));
                }),
            ),
            palette,
        ))
        .child(presets)
        .child(settings_pages::pref_option_button(
            gpui_view::action_button(
                "volume-up".to_owned(),
                "+".to_owned(),
                "Increase volume 5%".to_owned(),
                None,
                Rc::new(move || {
                    let _ = up_tx.try_send(Action::Attention(preferences::Attention {
                        volume: f64::from(up_step) / 100.,
                        ..attention
                    }));
                }),
            ),
            palette,
        ))
}

fn office_settings_rows(
    store: &office::OfficeStore,
    compact: bool,
    palette: ShellPalette,
    on_action: Rc<dyn Fn(office::OfficeAction)>,
) -> Stateful<Div> {
    use office::{OfficeAction, OfficeBubbles, OfficeMotion, OfficeQuality, OfficeStartView};
    let prefs = &store.preferences;
    let start_conv = on_action.clone();
    let start_office = on_action.clone();
    let toggle_labels = on_action.clone();
    let toggle_follow = on_action.clone();
    let toggle_motion = on_action.clone();
    let retry_save = on_action.clone();

    let start_track = settings_pages::pref_segmented_group(
        "office-pref-start-view",
        Role::RadioGroup,
        "Start view",
        220.,
        palette,
    )
    .child(settings_pages::pref_segment_button(
        gpui_view::action_button(
            "office-pref-start-conversation".to_owned(),
            "Conversation".to_owned(),
            "Conversation".to_owned(),
            Some(prefs.start_view == OfficeStartView::Conversation),
            Rc::new(move || {
                start_conv(OfficeAction::SetStartView(OfficeStartView::Conversation));
            }),
        )
        .role(Role::RadioButton),
        prefs.start_view == OfficeStartView::Conversation,
        palette,
    ))
    .child(settings_pages::pref_segment_button(
        gpui_view::action_button(
            "office-pref-start-office".to_owned(),
            "Office".to_owned(),
            "Office".to_owned(),
            Some(prefs.start_view == OfficeStartView::Office),
            Rc::new(move || {
                start_office(OfficeAction::SetStartView(OfficeStartView::Office));
            }),
        )
        .role(Role::RadioButton),
        prefs.start_view == OfficeStartView::Office,
        palette,
    ));
    let bubbles_order = [
        (OfficeBubbles::Off, "Off"),
        (OfficeBubbles::Status, "Status"),
        (OfficeBubbles::Excerpt, "Completed text"),
    ];
    let bubbles_at = bubbles_order
        .iter()
        .position(|(value, _)| *value == prefs.bubbles)
        .unwrap_or(0);
    let bubbles_label = bubbles_order[bubbles_at].1;
    let bubbles_choices: Vec<Choice> = bubbles_order
        .iter()
        .enumerate()
        .map(|(index, (_, label))| {
            let cycle = on_action.clone();
            let steps = (index + bubbles_order.len() - bubbles_at) % bubbles_order.len();
            let activate: Rc<dyn Fn()> = Rc::new(move || {
                for _ in 0..steps {
                    cycle(OfficeAction::CycleBubbles);
                }
            });
            (
                format!("office-pref-bubbles-{index}"),
                (*label).to_owned(),
                index == bubbles_at,
                activate,
            )
        })
        .collect();
    let quality_order = [
        (OfficeQuality::Standard, "Standard"),
        (OfficeQuality::Battery, "Battery saver"),
    ];
    let quality_label = match prefs.quality {
        OfficeQuality::Standard => "Standard",
        OfficeQuality::Battery => "Battery saver",
    };
    let quality_choices: Vec<Choice> = quality_order
        .iter()
        .enumerate()
        .map(|(index, (value, label))| {
            let cycle = on_action.clone();
            let selected = *value == prefs.quality;
            let activate: Rc<dyn Fn()> = Rc::new(move || {
                if !selected {
                    cycle(OfficeAction::CycleQuality);
                }
            });
            (
                format!("office-pref-quality-{index}"),
                (*label).to_owned(),
                selected,
                activate,
            )
        })
        .collect();
    let mut panel = div()
        .id("office-settings-panel")
        .scene_probe("office-settings-panel")
        .role(Role::Group)
        .aria_label("Office settings")
        .flex()
        .flex_col()
        .w_full()
        .child(settings_pages::pref_heading("Workspace", true, palette))
        .child(settings_pages::pref_row(
            "Start view",
            "Default workspace view.",
            compact,
            palette,
            start_track,
        ))
        .child(settings_pages::pref_switch_row(
            "office-pref-labels".to_owned(),
            "Character labels",
            "Show names beside characters on the floor.",
            prefs.labels,
            true,
            compact,
            palette,
            Rc::new(move || toggle_labels(OfficeAction::ToggleLabels)),
        ))
        .child(settings_pages::pref_switch_row(
            "office-pref-follow".to_owned(),
            "Follow selected character",
            "Keep the active agent centered as it moves.",
            prefs.follow_selected,
            true,
            compact,
            palette,
            Rc::new(move || toggle_follow(OfficeAction::ToggleFollowSelected)),
        ))
        .child(settings_pages::pref_row(
            "Speech bubbles",
            "",
            compact,
            palette,
            settings_pages::PrefMenu::new(
                "office-pref-bubbles",
                "Speech bubbles",
                bubbles_label,
                bubbles_choices,
                palette,
            ),
        ))
        .child(settings_pages::pref_row(
            "Rendering quality",
            "",
            compact,
            palette,
            settings_pages::PrefMenu::new(
                "office-pref-quality",
                "Rendering quality",
                quality_label,
                quality_choices,
                palette,
            ),
        ))
        .child(settings_pages::PrefMore::new(
            "office-pref-more",
            vec![
                settings_pages::pref_switch_row(
                    "office-pref-motion".to_owned(),
                    "Reduce motion",
                    "Limit character animation in the Office floor.",
                    prefs.motion == OfficeMotion::Reduced,
                    true,
                    compact,
                    palette,
                    Rc::new(move || toggle_motion(OfficeAction::ToggleMotion)),
                )
                .into_any_element(),
            ],
            palette,
        ));
    if let Some(message) = store.last_error.as_deref() {
        let mut banner = div()
            .id("office-settings-error")
            .role(Role::Alert)
            .w_full()
            .flex()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap(px(12.))
            .mt(px(12.))
            .px(px(12.))
            .py(px(10.))
            .rounded(px(8.))
            .border_1()
            .border_color(rgb(palette.danger_graphic))
            .bg(rgb(palette.danger_tonal))
            .child(
                div()
                    .text_size(px(14.))
                    .text_color(rgb(palette.danger_ink))
                    .child(message.to_owned()),
            );
        if store.pending_preferences.is_some() {
            banner = banner.child(settings_pages::pref_option_button(
                gpui_view::action_button(
                    "office-pref-retry".to_owned(),
                    "Retry save".to_owned(),
                    "Retry save".to_owned(),
                    None,
                    Rc::new(move || retry_save(OfficeAction::RetrySave)),
                ),
                palette,
            ));
        }
        panel = panel.child(banner);
    }
    panel
}

fn session_display_choices(
    appearance: presentation::Presentation,
    sender: Sender<Action>,
    palette: ShellPalette,
) -> Div {
    use presentation::{CompanionLaunch, Grouping};
    let mut panel = column().w_full();
    type Choices = &'static [(&'static str, &'static str, &'static str, PresentationChange)];
    let groups: [(&'static str, &'static str, Choices); 5] = [
        (
            "Theme",
            "Color scheme applied to workspace surfaces.",
            &[
                (
                    "theme-system",
                    "System",
                    "System",
                    PresentationChange::Theme("system"),
                ),
                (
                    "theme-light",
                    "Daylight",
                    "Daylight",
                    PresentationChange::Theme("light"),
                ),
                (
                    "theme-dark",
                    "Dark",
                    "Dark",
                    PresentationChange::Theme("dark"),
                ),
            ],
        ),
        (
            "Large pastes",
            "Large text stays editable in the composer.",
            &[
                (
                    "paste-compact",
                    "Compact",
                    "Compact placeholder",
                    PresentationChange::CompactPaste(true),
                ),
                (
                    "paste-full",
                    "Full text",
                    "Full text",
                    PresentationChange::CompactPaste(false),
                ),
            ],
        ),
        (
            "Reasoning",
            "Default visibility for model thinking traces.",
            &[
                (
                    "reasoning-expanded",
                    "Expanded",
                    "Expanded",
                    PresentationChange::Thinking(true),
                ),
                (
                    "reasoning-collapsed",
                    "Collapsed",
                    "Collapsed",
                    PresentationChange::Thinking(false),
                ),
            ],
        ),
        (
            "Tool calls",
            "Group related activity in the transcript.",
            &[
                (
                    "tool-calls-grouped",
                    "Grouped",
                    "Group consecutive calls",
                    PresentationChange::Grouping(Grouping::Auto),
                ),
                (
                    "tool-calls-separate",
                    "Separate",
                    "Show each call separately",
                    PresentationChange::Grouping(Grouping::Separate),
                ),
            ],
        ),
        (
            "Session companion at launch",
            "Only when the window is wide enough to dock it.",
            &[
                (
                    "companion-launch-docked",
                    "Open when wide",
                    "Open when the window is wide enough to dock it",
                    PresentationChange::CompanionLaunch(CompanionLaunch::Auto),
                ),
                (
                    "companion-launch-closed",
                    "Closed",
                    "Closed",
                    PresentationChange::CompanionLaunch(CompanionLaunch::Hide),
                ),
            ],
        ),
    ];
    for (name, desc, options) in groups {
        let mut track =
            settings_pages::pref_segmented_group(name, Role::RadioGroup, name, 230., palette);
        for &(id, text, aria, change) in options {
            let sender = sender.clone();
            let active = change.apply(appearance) == appearance;
            track = track.child(settings_pages::pref_segment_button(
                gpui_view::action_button(
                    id.into(),
                    text.into(),
                    aria.into(),
                    Some(active),
                    Rc::new(move || {
                        let _ = sender.try_send(Action::Presentation(change));
                    }),
                )
                .role(Role::RadioButton),
                active,
                palette,
            ));
        }
        panel = panel.child(settings_pages::pref_row(
            name,
            desc,
            appearance.compact,
            palette,
            track,
        ));
    }
    panel
}

struct WorkspaceSettingsInput<'a> {
    connected: bool,
    session: Option<&'a ui::SessionRow>,
    policy: Option<&'a crate::companion::SessionPolicy>,
    policy_error: Option<&'a str>,
    defaults: Option<ui::AutonomyModes>,
    session_busy: bool,
    draft_autonomy: Option<ui::Autonomy>,
    draft_goal: Option<&'a str>,
    draft_directory: Option<&'a str>,
    draft_locked: bool,
    directories: Option<&'a [ui::Directory]>,
    directories_unavailable: Option<&'a str>,
    compact: bool,
}

fn workspace_settings_section(
    input: WorkspaceSettingsInput<'_>,
    sender: Sender<Action>,
    palette: ShellPalette,
) -> Div {
    let compact = input.compact;
    let (scope_hint, scope_badge, scope_ink) = if let Some(session) = input.session {
        let mut hint = format!("Live session · {}", view::safe_text(&session.title));
        if let Some(dir) = session.directory.as_deref().filter(|d| !d.is_empty()) {
            hint.push_str(" · ");
            hint.push_str(&view::safe_text(dir));
        }
        let (badge, ink) = if !input.connected {
            ("Disconnected", palette.secondary_ink)
        } else if session.waiting {
            ("Waiting", palette.warning_ink)
        } else if session.running {
            ("Running", palette.success_ink)
        } else {
            ("Session", palette.current_ink)
        };
        (hint, badge, ink)
    } else if input.connected {
        (
            "New chat draft · applies to your next session.".to_owned(),
            "Draft",
            palette.ink,
        )
    } else {
        (
            "Connect to a backend to load workspace defaults.".to_owned(),
            "Disconnected",
            palette.secondary_ink,
        )
    };

    let autonomy_control: AnyElement = if input.session.is_some() {
        let label = input.policy.map_or("Not loaded", |policy| {
            crate::companion::SessionPolicy::labels(Some(policy)).1
        });
        let open_tx = sender.clone();
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(8.))
            .child(settings_pages::pref_value_badge(
                "settings-workspace-autonomy-value",
                label,
                if input.policy.is_some() {
                    palette.ink
                } else {
                    palette.secondary_ink
                },
                palette,
            ))
            .child(settings_pages::pref_plain_link(
                "settings-workspace-policy".to_owned(),
                "Open session".to_owned(),
                "Open session to change policy".to_owned(),
                palette,
                Rc::new(move || {
                    let _ = open_tx.try_send(Action::Intent(Intent::Show(Page::Chat)));
                }),
            ))
            .into_any_element()
    } else {
        let editable = input.connected && !input.draft_locked;
        let mut track = div()
            .id("settings-workspace-autonomy")
            .debug_selector(|| "settings-workspace-autonomy".to_owned())
            .scene_probe("settings-workspace-autonomy")
            .role(Role::RadioGroup)
            .aria_label("Autonomy")
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(2.))
            .p(px(3.))
            .max_w_full()
            .rounded(px(10.))
            .bg(rgb(palette.chrome))
            .border_1()
            .border_color(rgb(palette.divider));
        for (id, label, value) in [
            ("workspace-autonomy-default", "Default", None),
            (
                "workspace-autonomy-manual",
                "Manual",
                Some(ui::Autonomy::Manual),
            ),
            (
                "workspace-autonomy-approve_for_me",
                "Approve for me",
                Some(ui::Autonomy::ApproveForMe),
            ),
            ("workspace-autonomy-auto", "Auto", Some(ui::Autonomy::Auto)),
        ] {
            let active = input.draft_autonomy == value;
            if editable {
                let tx = sender.clone();
                track = track.child(
                    settings_pages::pref_segment_button(
                        gpui_view::action_button(
                            id.to_owned(),
                            label.to_owned(),
                            format!("Autonomy: {label}"),
                            Some(active),
                            Rc::new(move || {
                                let _ = tx.try_send(Action::Autonomy(value));
                            }),
                        )
                        .role(Role::RadioButton),
                        active,
                        palette,
                    )
                    .flex_none(),
                );
            } else {
                let disabled_id = format!("disabled-{id}");
                track = track.child(
                    div()
                        .id(disabled_id.clone())
                        .debug_selector(move || disabled_id.clone())
                        .scene_probe(&format!("disabled-{id}"))
                        .role(Role::RadioButton)
                        .aria_label(format!("Autonomy: {label}, unavailable"))
                        .flex()
                        .h(px(29.))
                        .px(px(10.))
                        .items_center()
                        .justify_center()
                        .rounded(px(7.))
                        .text_size(px(14.))
                        .whitespace_nowrap()
                        .opacity(0.55)
                        .text_color(rgb(if active {
                            palette.ink
                        } else {
                            palette.secondary_ink
                        }))
                        .when(active, |el| {
                            el.bg(rgb(palette.recess))
                                .border_1()
                                .border_color(rgb(palette.divider))
                        })
                        .child(label),
                );
            }
        }
        track.into_any_element()
    };

    let autonomy_hint = if input.session.is_some() {
        if let Some(policy) = input.policy {
            let mut text = format!(
                "Permissions {} · Guardrails {} · Answers {}",
                policy.permissions, policy.guardrails, policy.answers
            );
            if let Some(saved) = input.defaults {
                text.push_str(&format!(
                    " · Saved default: {}/{}/{}",
                    saved.0[0].value(),
                    saved.0[1].value(),
                    saved.0[2].value()
                ));
            }
            text
        } else if let Some(err) = input.policy_error {
            view::safe_text(err)
        } else {
            "Effective policy is not loaded yet for this session. Open the session to inspect or edit."
                .to_owned()
        }
    } else if input.draft_locked {
        "Draft is locked until sending finishes.".to_owned()
    } else {
        "Approval mode for new sessions; permission denies always win.".to_owned()
    };

    let (sandbox_label, sandbox_hint, sandbox_ink) = if let Some(policy) = input.policy {
        let full = policy.execution == ui::ExecutionMode::FullAccess;
        (
            policy.execution.label(),
            "Active execution mode for this session. Open the session to change with confirmation.",
            if full {
                palette.warning_ink
            } else {
                palette.success_ink
            },
        )
    } else if input.session.is_some() {
        (
            "Not loaded",
            "Execution mode is not loaded yet for this session.",
            palette.secondary_ink,
        )
    } else {
        (
            "Per session",
            "Isolate commands from the host; configured per session once started.",
            palette.secondary_ink,
        )
    };

    let (defer_label, defer_hint, defer_ink) = if let Some(policy) = input.policy {
        (
            if policy.deferred { "On" } else { "Off" },
            "Keep ordinary decisions in Review and continue independent work.",
            if policy.deferred {
                palette.current_ink
            } else {
                palette.ink
            },
        )
    } else if input.session.is_some() {
        (
            "Not loaded",
            "Deferral state is not loaded yet for this session.",
            palette.secondary_ink,
        )
    } else {
        (
            "Per session",
            "Keep ordinary decisions in Review; configured per session once started.",
            palette.secondary_ink,
        )
    };

    let (goal_hint, goal_control): (String, AnyElement) = if input.session.is_some() {
        let open_tx = sender.clone();
        let hint = if let Some(policy) = input.policy {
            let (goal_label, _, _) = crate::companion::SessionPolicy::labels(Some(policy));
            let mut parts = vec![goal_label];
            if let Some((text, _)) = &policy.goal {
                parts.push(view::safe_text(text));
            } else if let Some((text, _, _)) = &policy.goal_request {
                parts.push(format!("Requested: {}", view::safe_text(text)));
            }
            if let Some(accepted) = policy.goal_accepted_label(input.session_busy) {
                parts.push(accepted);
            }
            parts.join(" · ")
        } else {
            "Open the session to inspect, set, or stop its goal.".to_owned()
        };
        (
            hint,
            settings_pages::pref_plain_link(
                "settings-workspace-goal".to_owned(),
                "Open session".to_owned(),
                "Open session to manage goal".to_owned(),
                palette,
                Rc::new(move || {
                    let _ = open_tx.try_send(Action::Intent(Intent::Show(Page::Chat)));
                }),
            )
            .into_any_element(),
        )
    } else if let Some(goal) = input.draft_goal.filter(|g| !g.trim().is_empty()) {
        (
            format!("Drafted objective: {}", view::safe_text(goal)),
            settings_pages::pref_value_badge(
                "settings-workspace-goal-draft",
                "Draft",
                palette.current_ink,
                palette,
            )
            .into_any_element(),
        )
    } else {
        (
            "No active session. Set a goal after starting a session.".to_owned(),
            settings_pages::pref_value_badge(
                "settings-workspace-goal-empty",
                "No session",
                palette.secondary_ink,
                palette,
            )
            .into_any_element(),
        )
    };

    let mut section = column()
        .w_full()
        .child(settings_pages::pref_heading(
            "Session defaults",
            true,
            palette,
        ))
        .child(settings_pages::pref_row(
            "Scope",
            scope_hint,
            compact,
            palette,
            settings_pages::pref_value_badge(
                "settings-workspace-scope",
                scope_badge,
                scope_ink,
                palette,
            ),
        ))
        .child(settings_pages::pref_row(
            "Autonomy",
            autonomy_hint,
            compact,
            palette,
            autonomy_control,
        ))
        .child(settings_pages::pref_row(
            "Sandbox",
            sandbox_hint,
            compact,
            palette,
            settings_pages::pref_value_badge(
                "settings-workspace-sandbox",
                sandbox_label,
                sandbox_ink,
                palette,
            ),
        ))
        .child(settings_pages::pref_row(
            "Defer unresolved decisions",
            defer_hint,
            compact,
            palette,
            settings_pages::pref_value_badge(
                "settings-workspace-defer",
                defer_label,
                defer_ink,
                palette,
            ),
        ))
        .child(settings_pages::pref_row(
            "Session goal",
            goal_hint,
            compact,
            palette,
            goal_control,
        ))
        .child(settings_pages::pref_heading("Workspaces", false, palette));

    let active_dir = input
        .session
        .and_then(|session| session.directory.as_deref())
        .or(input.draft_directory);
    let choose_tx = sender.clone();
    section = section.child(settings_pages::pref_row(
        "Working folder",
        active_dir
            .filter(|dir| !dir.is_empty())
            .map_or_else(|| "Server default workspace".to_owned(), view::safe_text),
        compact,
        palette,
        settings_pages::pref_option_button(
            gpui_view::action_button(
                "settings-workspace-choose-folder".to_owned(),
                "Choose folder…".to_owned(),
                "Choose workspace folder".to_owned(),
                None,
                Rc::new(move || {
                    let _ = choose_tx.try_send(Action::ChooseFolder);
                }),
            ),
            palette,
        ),
    ));

    if let Some(dirs) = input.directories {
        let can_switch_draft = input.connected && input.session.is_none() && !input.draft_locked;
        if can_switch_draft {
            let default_selected = input.draft_directory.is_none();
            let default_tx = sender.clone();
            section = section.child(settings_pages::pref_row(
                "Server default workspace",
                "Use the backend default directory for new sessions.",
                compact,
                palette,
                if default_selected {
                    settings_pages::pref_value_badge(
                        "settings-workspace-dir-default-active",
                        "Selected",
                        palette.current_ink,
                        palette,
                    )
                    .into_any_element()
                } else {
                    settings_pages::pref_option_button(
                        gpui_view::action_button(
                            "settings-workspace-dir-default".to_owned(),
                            "Use default".to_owned(),
                            "Use server default workspace".to_owned(),
                            Some(false),
                            Rc::new(move || {
                                let _ = default_tx.try_send(Action::Directory(None));
                            }),
                        ),
                        palette,
                    )
                    .into_any_element()
                },
            ));
        }
        for (index, dir) in dirs.iter().enumerate() {
            let is_session_dir = input
                .session
                .and_then(|s| s.directory.as_deref())
                .is_some_and(|path| path == dir.path);
            let is_draft_dir = input.session.is_none()
                && input.draft_directory.is_some_and(|path| path == dir.path);
            let control: AnyElement = if is_session_dir {
                settings_pages::pref_value_badge(
                    format!("settings-workspace-dir-session-{index}"),
                    "Current session",
                    palette.current_ink,
                    palette,
                )
                .into_any_element()
            } else if is_draft_dir {
                settings_pages::pref_value_badge(
                    format!("settings-workspace-dir-draft-active-{index}"),
                    "Selected",
                    palette.current_ink,
                    palette,
                )
                .into_any_element()
            } else if can_switch_draft {
                let dir_path = dir.path.clone();
                let tx = sender.clone();
                settings_pages::pref_option_button(
                    gpui_view::action_button(
                        format!("settings-workspace-dir-{index}"),
                        "Use for draft".to_owned(),
                        format!("Use workspace {}", view::safe_text(&dir.name)),
                        Some(false),
                        Rc::new(move || {
                            let _ = tx.try_send(Action::Directory(Some(dir_path.clone())));
                        }),
                    ),
                    palette,
                )
                .into_any_element()
            } else {
                settings_pages::pref_value_badge(
                    format!("settings-workspace-dir-readonly-{index}"),
                    "Registered",
                    palette.secondary_ink,
                    palette,
                )
                .into_any_element()
            };
            section = section.child(settings_pages::pref_row(
                view::safe_text(&dir.name),
                view::safe_text(&dir.path),
                compact,
                palette,
                control,
            ));
        }
        if input.session.is_none()
            && input
                .draft_directory
                .is_some_and(|path| !dirs.iter().any(|dir| dir.path == path))
        {
            section = section.child(
                div()
                    .id("settings-workspace-dir-unavailable")
                    .debug_selector(|| "settings-workspace-dir-unavailable".to_owned())
                    .scene_probe("settings-workspace-dir-unavailable")
                    .role(Role::Alert)
                    .w_full()
                    .py(px(10.))
                    .border_t_1()
                    .border_color(rgb(palette.divider))
                    .text_size(px(14.))
                    .text_color(rgb(palette.danger_ink))
                    .child("Previous workspace (unavailable)"),
            );
        }
    } else if let Some(message) = input.directories_unavailable {
        section = section.child(settings_pages::pref_row(
            "Registered workspaces",
            message.to_owned(),
            compact,
            palette,
            settings_pages::pref_value_badge(
                "settings-workspace-dirs-unavailable",
                "Read failed",
                palette.secondary_ink,
                palette,
            ),
        ));
    }

    let workspace_sender = sender.clone();
    let models_sender = sender;
    section
        .child(settings_pages::pref_heading("Navigation", false, palette))
        .child(settings_pages::pref_link_row(
            "settings-workspace".to_owned(),
            "Workspaces",
            "Manage workspace folders and defaults.",
            "Workspaces",
            compact,
            palette,
            Rc::new(move || {
                let _ = workspace_sender.try_send(Action::Intent(Intent::Show(Page::Workspaces)));
            }),
        ))
        .child(settings_pages::pref_link_row(
            "settings-workspace-models".to_owned(),
            "Model & reasoning",
            "Use your own model and variant.",
            "Models & providers",
            compact,
            palette,
            Rc::new(move || {
                let _ = models_sender.try_send(Action::SettingsPage(54));
            }),
        ))
}

struct AgentsSettingsInput<'a> {
    settings: Option<&'a Read<ui::AgentSettings>>,
    notice: Option<&'a str>,
    writable: bool,
    has_session: bool,
    session_agent: Option<String>,
    selected_session: Option<&'a str>,
    system: Option<&'a ui::SystemView>,
    catalog: Option<&'a crate::slash::ComposerCatalog>,
    compact: bool,
}

fn agents_settings_section(
    input: AgentsSettingsInput<'_>,
    sender: Sender<Action>,
    palette: ShellPalette,
) -> Div {
    let compact = input.compact;
    let agents_rows = input
        .system
        .map(|view| management::rows(view.sections.get("Agents")))
        .unwrap_or(&[]);
    let session_skills = input
        .system
        .map(|view| management::rows(view.sections.get("Session skills")))
        .unwrap_or(&[]);
    let active_skills: Vec<_> = session_skills
        .iter()
        .filter(|row| management::text(row, "state") == Some("active"))
        .collect();
    let conflicts = input
        .system
        .map(|view| management::skill_choices(view, input.selected_session))
        .unwrap_or_default();

    let agent_summary = if let Some(agent) = input.session_agent.as_deref() {
        format!("Active session author: {agent}")
    } else if !agents_rows.is_empty() {
        format!("{} agents loaded from backend.", agents_rows.len())
    } else if let Some(catalog) = input.catalog {
        if catalog.agents_loading {
            "Loading agents catalog…".to_owned()
        } else if let Some(err) = catalog.agent_error.as_deref() {
            view::safe_text(err)
        } else if !catalog.agents.is_empty() {
            format!("{} agents available in catalog.", catalog.agents.len())
        } else {
            "No agents reported for this scope.".to_owned()
        }
    } else {
        "Open Agents & skills to load configured agents and defaults.".to_owned()
    };

    let open_agents_tx = sender.clone();
    let session_row = settings_pages::pref_row(
        "Session agent",
        agent_summary,
        compact,
        palette,
        settings_pages::pref_plain_link(
            "settings-agents".to_owned(),
            "Open agents & skills".to_owned(),
            "Open agents & skills".to_owned(),
            palette,
            Rc::new(move || {
                let _ = open_agents_tx.try_send(Action::System(management::Tab::AgentsSkills));
            }),
        ),
    );
    let current = match input.settings {
        Some(Read::Ready(current)) => Some(current),
        _ => None,
    };
    let writable = input.writable && current.is_some();
    let no_value = |id: &'static str| {
        settings_pages::pref_value_badge(
            id,
            "Runtime sent no value",
            palette.secondary_ink,
            palette,
        )
        .into_any_element()
    };
    let default_agent = match current {
        Some(current) => {
            let choices: Vec<Choice> = input
                .catalog
                .map(|catalog| catalog.agents.as_slice())
                .unwrap_or_default()
                .iter()
                .filter(|agent| agent.mode != "subagent")
                .map(|agent| {
                    let sender = sender.clone();
                    let id = agent.id.clone();
                    let activate: Rc<dyn Fn()> = Rc::new(move || {
                        if writable {
                            let _ = sender.try_send(Action::BackendSettingsChange(
                                ui::BackendSettingsChange::DefaultAgent(id.clone()),
                            ));
                        }
                    });
                    (
                        format!("settings-default-agent-{}", agent.id),
                        view::safe_text(&agent.name),
                        agent.id == current.default_agent,
                        activate,
                    )
                })
                .collect();
            let name = choices.iter().find(|choice| choice.2).map_or_else(
                || view::safe_text(&current.default_agent),
                |choice| choice.1.clone(),
            );
            settings_pages::PrefMenu::new(
                "settings-default-agent",
                "Default agent",
                name,
                choices,
                palette,
            )
            .into_any_element()
        }
        None => no_value("settings-default-agent-unreported"),
    };
    let switch = |id: &'static str,
                  label: &'static str,
                  value: Option<bool>,
                  change: fn(bool) -> ui::BackendSettingsChange| {
        let Some(on) = value else {
            return div()
                .flex()
                .items_center()
                .gap(px(10.))
                .child(no_value(id))
                .child(settings_pages::pref_toggle_button(
                    id.to_owned(),
                    label.to_owned(),
                    false,
                    false,
                    palette,
                    Rc::new(|| {}),
                ))
                .into_any_element();
        };
        let sender = sender.clone();
        settings_pages::pref_toggle_button(
            id.to_owned(),
            label.to_owned(),
            on,
            writable,
            palette,
            Rc::new(move || {
                let _ = sender.try_send(Action::BackendSettingsChange(change(!on)));
            }),
        )
        .into_any_element()
    };
    let mut section = column()
        .w_full()
        .child(settings_pages::pref_heading("Defaults", true, palette))
        .child(settings_pages::pref_row(
            "Default agent",
            "",
            compact,
            palette,
            default_agent,
        ))
        .child(settings_pages::pref_row(
            "Skill activation",
            "Off turns skills off for every Session.",
            compact,
            palette,
            switch(
                "settings-agents-skill-activation",
                "Skill activation",
                current.map(|current| current.skills),
                ui::BackendSettingsChange::SkillActivation,
            ),
        ))
        .child(settings_pages::pref_row(
            "Project memory",
            "Include relevant notes in the next turn.",
            compact,
            palette,
            switch(
                "settings-agents-project-memory",
                "Project memory",
                current.map(|current| current.memory),
                ui::BackendSettingsChange::ProjectMemory,
            ),
        ));
    if let Some(notice) = input.notice {
        section = section.child(
            div()
                .id("settings-agents-notice")
                .debug_selector(|| "settings-agents-notice".into())
                .role(Role::Alert)
                .text_size(px(13.))
                .text_color(rgb(palette.secondary_ink))
                .child(view::safe_text(notice)),
        );
    }
    let mut extras = column().w_full().child(session_row);
    if !agents_rows.is_empty() {
        for (index, row) in agents_rows.iter().take(6).enumerate() {
            let name = management::text(row, "name")
                .or_else(|| management::text(row, "id"))
                .unwrap_or("Agent");
            let id = management::text(row, "id").unwrap_or_default();
            let badge_id = match index {
                0 => "settings-agents-row-0",
                1 => "settings-agents-row-1",
                2 => "settings-agents-row-2",
                3 => "settings-agents-row-3",
                4 => "settings-agents-row-4",
                _ => "settings-agents-row-5",
            };
            extras = extras.child(settings_pages::pref_row(
                view::safe_text(name),
                if id.is_empty() {
                    String::new()
                } else {
                    view::safe_text(id)
                },
                true,
                palette,
                settings_pages::pref_value_badge(badge_id, "Configured", palette.ink, palette),
            ));
        }
    } else if let Some(catalog) = input.catalog.filter(|c| !c.agents.is_empty()) {
        for (index, agent) in catalog.agents.iter().take(6).enumerate() {
            let badge_id = match index {
                0 => "settings-agents-catalog-agent-0",
                1 => "settings-agents-catalog-agent-1",
                2 => "settings-agents-catalog-agent-2",
                3 => "settings-agents-catalog-agent-3",
                4 => "settings-agents-catalog-agent-4",
                _ => "settings-agents-catalog-agent-5",
            };
            let hint = agent
                .description
                .as_deref()
                .map_or_else(|| view::safe_text(&agent.id), view::safe_text);
            extras = extras.child(settings_pages::pref_row(
                view::safe_text(&agent.name),
                hint,
                true,
                palette,
                settings_pages::pref_value_badge(
                    badge_id,
                    view::safe_text(&agent.mode),
                    palette.secondary_ink,
                    palette,
                ),
            ));
        }
    }

    if !conflicts.is_empty() {
        let conflict_tx = sender.clone();
        section = section.child(
            div()
                .id("settings-agents-skill-conflict")
                .debug_selector(|| "settings-agents-skill-conflict".to_owned())
                .scene_probe("settings-agents-skill-conflict")
                .role(Role::Alert)
                .w_full()
                .flex()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(px(12.))
                .py(px(12.))
                .px(px(12.))
                .mb(px(8.))
                .rounded(px(8.))
                .border_1()
                .border_color(rgb(palette.danger_graphic))
                .bg(rgb(palette.danger_tonal))
                .child(
                    div()
                        .text_size(px(14.))
                        .text_color(rgb(palette.danger_ink))
                        .child(if conflicts.len() == 1 {
                            "1 active skill conflict requires resolution.".to_owned()
                        } else {
                            format!(
                                "{} active skill conflict choices require resolution.",
                                conflicts.len()
                            )
                        }),
                )
                .child(settings_pages::pref_option_button(
                    gpui_view::action_button(
                        "settings-agents-skill-conflict-open".to_owned(),
                        "Resolve conflicts".to_owned(),
                        "Open Agents & skills to resolve active skill conflicts".to_owned(),
                        None,
                        Rc::new(move || {
                            let _ =
                                conflict_tx.try_send(Action::System(management::Tab::AgentsSkills));
                        }),
                    ),
                    palette,
                )),
        );
    }

    extras = extras.child(settings_pages::pref_heading(
        "Active skills",
        false,
        palette,
    ));
    if input.system.is_some() {
        if active_skills.is_empty() {
            extras = extras.child(settings_pages::pref_row(
                "Session skills",
                if input.has_session {
                    "No active skills reported for this session."
                } else {
                    "Open a session to inspect active skills."
                },
                compact,
                palette,
                settings_pages::pref_value_badge(
                    "settings-agents-active-skills-empty",
                    "0 active",
                    palette.secondary_ink,
                    palette,
                ),
            ));
        } else {
            for (index, skill) in active_skills.iter().take(8).enumerate() {
                let id = management::text(skill, "id").unwrap_or("skill");
                let name = management::text(skill, "name").unwrap_or(id);
                let badge_id = match index {
                    0 => "settings-agents-active-skill-0",
                    1 => "settings-agents-active-skill-1",
                    2 => "settings-agents-active-skill-2",
                    3 => "settings-agents-active-skill-3",
                    4 => "settings-agents-active-skill-4",
                    5 => "settings-agents-active-skill-5",
                    6 => "settings-agents-active-skill-6",
                    _ => "settings-agents-active-skill-7",
                };
                extras = extras.child(settings_pages::pref_row(
                    view::safe_text(name),
                    view::safe_text(id),
                    true,
                    palette,
                    settings_pages::pref_value_badge(
                        badge_id,
                        "Active",
                        palette.success_ink,
                        palette,
                    ),
                ));
            }
        }
    } else if let Some(catalog) = input.catalog {
        let refresh_tx = sender.clone();
        extras = extras.child(settings_pages::pref_row(
            "Session skills",
            if catalog.skills_loading {
                "Loading skills catalog…"
            } else if catalog.skill_error.is_some() {
                "Skills catalog failed to load."
            } else {
                "Active session skills have not been loaded yet. Open Agents & skills to inspect."
            },
            compact,
            palette,
            settings_pages::pref_plain_link(
                "settings-agents-skills-load".to_owned(),
                "Inspect active".to_owned(),
                "Open Agents & skills to inspect active session skills".to_owned(),
                palette,
                Rc::new(move || {
                    let _ = refresh_tx.try_send(Action::System(management::Tab::AgentsSkills));
                }),
            ),
        ));
        for (index, skill) in catalog.skills.iter().take(6).enumerate() {
            let badge_id = match index {
                0 => "settings-agents-catalog-skill-0",
                1 => "settings-agents-catalog-skill-1",
                2 => "settings-agents-catalog-skill-2",
                3 => "settings-agents-catalog-skill-3",
                4 => "settings-agents-catalog-skill-4",
                _ => "settings-agents-catalog-skill-5",
            };
            let hint = skill
                .description
                .as_deref()
                .map_or_else(|| view::safe_text(&skill.id), view::safe_text);
            extras = extras.child(settings_pages::pref_row(
                view::safe_text(&skill.name),
                hint,
                true,
                palette,
                settings_pages::pref_value_badge(
                    badge_id,
                    if skill.slash {
                        "Catalog · /"
                    } else {
                        "Catalog"
                    },
                    palette.secondary_ink,
                    palette,
                ),
            ));
        }
    } else {
        let refresh_tx = sender.clone();
        extras = extras.child(settings_pages::pref_link_row(
            "settings-agents-skills-load".to_owned(),
            "Session skills",
            "Open Agents & skills to inspect active skills and resolve conflicts.",
            "Open agents & skills",
            compact,
            palette,
            Rc::new(move || {
                let _ = refresh_tx.try_send(Action::System(management::Tab::AgentsSkills));
            }),
        ));
    }

    section = section.child(settings_pages::PrefMore::new(
        "settings-agents-more",
        vec![extras.into_any_element()],
        palette,
    ));
    let team_sender = sender.clone();
    let workspace_sender = sender.clone();
    let skills_sender = sender.clone();
    let conflict_sender = sender;
    section
        .child(settings_pages::pref_heading("Team", false, palette))
        .child(settings_pages::pref_link_row(
            "settings-agents-team".to_owned(),
            "Team tree",
            "Trace each agent and its running processes.",
            "Team",
            compact,
            palette,
            Rc::new(move || {
                let _ = team_sender.try_send(Action::Intent(Intent::Show(Page::Team)));
            }),
        ))
        .child(settings_pages::pref_link_row(
            "settings-agents-workspace-row".to_owned(),
            "Workspace",
            "Autonomy, sandbox, session goal and workspaces.",
            "Workspace",
            compact,
            palette,
            Rc::new(move || {
                let _ = workspace_sender.try_send(Action::SettingsPage(50));
            }),
        ))
        .child(settings_pages::pref_heading(
            "Related pages",
            false,
            palette,
        ))
        .child(settings_pages::pref_link_row(
            "settings-agents-skills".to_owned(),
            "Skills",
            "",
            "Skills",
            compact,
            palette,
            Rc::new(move || {
                let _ = skills_sender.try_send(Action::OpenScreen(105));
            }),
        ))
        .child(settings_pages::pref_link_row(
            "settings-agents-skill-conflicts-page".to_owned(),
            "Skill conflict",
            "",
            "Skill conflict",
            compact,
            palette,
            Rc::new(move || {
                let _ = conflict_sender.try_send(Action::OpenScreen(95));
            }),
        ))
}

fn active_machine(connected: bool, mode: Mode, shared_endpoint: Option<&str>) -> String {
    if !connected {
        return "Not connected".to_owned();
    }
    let remote_host = match mode {
        Mode::Own => None,
        Mode::Shared => shared_endpoint
            .and_then(|endpoint| url::Url::parse(endpoint.trim()).ok())
            .and_then(|endpoint| endpoint.host_str().map(str::to_owned))
            .filter(|host| !matches!(host.as_str(), "127.0.0.1" | "localhost" | "[::1]")),
    };
    remote_host.map_or_else(|| "This Mac".to_owned(), |host| view::safe_text(&host))
}

impl Desktop {
    fn dots_switch(&self) -> Option<(bool, Action)> {
        let revision = self.state.connection.revision()?;
        let system = view::visible(&self.state.system, Some(revision))
            .filter(|view| view.source == self.system_source())?;
        let mut actions = management::dots_access_actions(system);
        let on = actions
            .iter()
            .any(|access| matches!(access, ui::DotsAccess::Revoke { .. }));
        actions.retain(|access| matches!(access, ui::DotsAccess::Revoke { .. }) == on);
        let access = actions.into_iter().next()?;
        Some((
            on,
            Action::SystemChange(
                revision,
                system.source.clone(),
                ui::SystemChange::DotsAccess(access),
            ),
        ))
    }

    fn integration_switches(
        &self,
        switches: &Read<ui::IntegrationSwitches>,
        enabled: bool,
        palette: ShellPalette,
    ) -> Stateful<Div> {
        let compact = self.appearance.compact;
        let rows = match switches {
            Read::Ready(current) => {
                let row = |id: &str,
                           label: &'static str,
                           hint: &'static str,
                           on: bool,
                           change: ui::BackendSettingsChange| {
                    let sender = self.sender.clone();
                    settings_pages::pref_switch_row(
                        id.to_owned(),
                        label,
                        hint,
                        on,
                        enabled,
                        compact,
                        palette,
                        Rc::new(move || {
                            let _ = sender.try_send(Action::BackendSettingsChange(change.clone()));
                        }),
                    )
                };
                column()
                    .w_full()
                    .child(row(
                        "integration-plugins",
                        "Plugins",
                        "Load configured extensions. Built-in tools stay.",
                        current.plugins,
                        ui::BackendSettingsChange::Plugins(!current.plugins),
                    ))
                    .child(row(
                        "integration-mcp-servers",
                        "MCP servers",
                        "Connect configured servers. Their settings are kept.",
                        current.mcp_servers,
                        ui::BackendSettingsChange::McpServers(!current.mcp_servers),
                    ))
            }
            Read::Failed(error) => column().child(hint(view::safe_text(error), palette)),
            Read::Loading => column().child(hint("Reading status…", palette)),
            Read::Unavailable => column().child(hint("Switches unavailable.", palette)),
        };
        let rows = rows.child(integration_related_rows(
            &self.sender,
            self.dots_switch(),
            compact,
            palette,
        ));
        flat_settings_section("settings-integrations", "Connections", true, palette, rows)
    }
}

impl Desktop {
    fn voice_output_row(&self, compact: bool, palette: ShellPalette) -> Div {
        use crate::voice_audio::{OutputChoice, missing_output_note};
        let present = ycoding_client::voice_device::output_devices();
        let chosen = self.voice.prefs.output.as_ref();
        let missing = missing_output_note(chosen, &present);
        let active = chosen
            .filter(|_| missing.is_none())
            .map(|output| output.uid.as_str());
        let option = |id: String, label: String, choice: Option<OutputChoice>| {
            let selected = active == choice.as_ref().map(|output| output.uid.as_str());
            let sender = self.sender.clone();
            let activate: Rc<dyn Fn()> = Rc::new(move || {
                let _ = sender.try_send(Action::Voice(voice::Action::Output(choice.clone())));
            });
            (id, label, selected, activate)
        };
        let mut choices = vec![option(
            "voice-output-default".to_owned(),
            "System default".to_owned(),
            None,
        )];
        for (index, device) in present.iter().enumerate() {
            choices.push(option(
                format!("voice-output-{index}"),
                device.name.clone(),
                Some(OutputChoice {
                    uid: device.uid.clone(),
                    name: device.name.clone(),
                }),
            ));
        }
        let current = choices
            .iter()
            .find(|choice| choice.2)
            .map_or_else(|| "System default".to_owned(), |choice| choice.1.clone());
        let devices = settings_pages::PrefMenu::new(
            "voice-output",
            "Output device",
            current,
            choices,
            palette,
        );
        settings_pages::pref_row(
            "Output device",
            missing.unwrap_or_else(|| "Plays voice samples, cues and voice chat.".to_owned()),
            compact,
            palette,
            devices,
        )
    }

    fn voice_rows(&self, compact: bool, palette: ShellPalette) -> Div {
        use crate::voice_audio::{Cue, Persona};
        let saved = &self.voice.prefs;
        let (persona, cue) = (saved.persona, saved.cue);
        let voice = saved.voice().unwrap_or("No voice chosen").to_owned();
        let segment = |id: String, label: String, selected: bool, next: (Persona, Cue)| {
            let sender = self.sender.clone();
            settings_pages::pref_segment_button(
                gpui_view::action_button(
                    id,
                    label.clone(),
                    label,
                    Some(selected),
                    Rc::new(move || {
                        let _ =
                            sender.try_send(Action::Voice(voice::Action::Prefer(next.0, next.1)));
                    }),
                ),
                selected,
                palette,
            )
        };
        let mut personas = settings_pages::pref_segmented_group(
            "voice-persona",
            Role::Group,
            "Persona",
            216.,
            palette,
        );
        for option in Persona::ALL {
            let label = option.label().to_owned();
            personas = personas.child(segment(
                format!("voice-persona-{label}"),
                label,
                option == persona,
                (option, cue),
            ));
        }
        let mut sounds = settings_pages::pref_segmented_group(
            "voice-sounds",
            Role::Group,
            "Sounds",
            216.,
            palette,
        );
        for option in Cue::ALL {
            let label = option.label().to_owned();
            sounds = sounds.child(segment(
                format!("voice-sounds-{label}"),
                label,
                option == cue,
                (persona, option),
            ));
        }
        let playing = self.voice_card_bars().is_some();
        let bars = self
            .voice_card_bars()
            .filter(|bars| !bars.is_empty())
            .map_or_else(|| vec![0.; 48], <[f32]>::to_vec);
        let missing = if saved.source.cloud().is_some() && !self.voice_ready() {
            Some(self.voice_setup_issue().to_owned())
        } else if saved.voice().is_none() {
            Some("No voice chosen.".to_owned())
        } else {
            None
        };
        let waveform = div()
            .id("voice-waveform")
            .debug_selector(|| "voice-waveform".into())
            .flex()
            .flex_none()
            .items_center()
            .gap(px(1.))
            .h(px(40.))
            .children(bars.into_iter().map(|level| {
                div()
                    .w(px(2.))
                    .h(px(1. + 38. * level.clamp(0., 1.)))
                    .bg(rgb(palette.accent_graphic))
            }));
        let sample = match voice_card(missing.is_some(), playing) {
            VoiceCard::Setup => self.button(
                "voice-card-setup",
                "Set up voice",
                None,
                Action::Voice(voice::Action::Lab(super::voice_lab::Action::Open)),
            ),
            VoiceCard::Play => self.button(
                "voice-sample-play",
                "Play",
                Some(false),
                Action::Voice(voice::Action::Sample),
            ),
            VoiceCard::Stop => self.button(
                "voice-sample-stop",
                "Stop",
                Some(true),
                Action::Voice(voice::Action::StopSample),
            ),
        };
        let sample = settings_pages::pref_option_button(sample, palette);
        let card = div()
            .scene_probe("settings-voice-summary")
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(16.))
            .w_full()
            .p(px(20.))
            .rounded(px(14.))
            .border_1()
            .border_color(rgb(palette.divider))
            .bg(rgb(palette.sheet))
            .child(sample)
            .child(
                column()
                    .gap(px(2.))
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(palette.ink))
                            .child(format!("{voice} · {}", persona.label())),
                    )
                    .child(
                        div()
                            .text_size(px(13.))
                            .text_color(rgb(palette.secondary_ink))
                            .child(missing.unwrap_or_else(|| {
                                format!("{} · {}", saved.speed.label(), saved.chat_summary())
                            })),
                    ),
            )
            .child(waveform);
        column()
            .w_full()
            .child(card)
            .child({
                let sender = self.sender.clone();
                settings_pages::pref_link_row(
                    "voice-choose".to_owned(),
                    "Choose a voice",
                    "Listen before choosing.",
                    "Choose a voice",
                    compact,
                    palette,
                    Rc::new(move || {
                        let _ = sender.try_send(Action::Voice(voice::Action::Lab(
                            super::voice_lab::Action::Open,
                        )));
                    }),
                )
            })
            .child(settings_pages::pref_row(
                "Persona",
                "For voice chat and Live Control.",
                compact,
                palette,
                personas,
            ))
            .child(settings_pages::pref_row(
                "Sounds",
                "Start, pause and end cues.",
                compact,
                palette,
                sounds,
            ))
            .child(settings_pages::pref_heading("Output", false, palette))
            .child(self.voice_output_row(compact, palette))
            .child(settings_pages::pref_heading(
                "Related pages",
                false,
                palette,
            ))
            .child({
                let sender = self.sender.clone();
                settings_pages::pref_link_row(
                    "voice-lab-open".to_owned(),
                    "Voice conversation",
                    "",
                    "Voice conversation",
                    compact,
                    palette,
                    Rc::new(move || {
                        let _ = sender.try_send(Action::Voice(voice::Action::Lab(
                            super::voice_lab::Action::Open,
                        )));
                    }),
                )
            })
    }
}

struct BackendSections {
    machine: Div,
    diagnostics: Option<Stateful<Div>>,
    permissions: Option<Stateful<Div>>,
    integrations: Option<Stateful<Div>>,
}

#[derive(Clone, Copy)]
enum Tone {
    Accent,
    Success,
    Warning,
    Danger,
    Neutral,
}

/// A state label: a dot and bold mono text in the tone's ink, never a filled chip.
fn state_text(label: impl Into<gpui::SharedString>, tone: Tone, palette: ShellPalette) -> Div {
    let (ink, dot) = match tone {
        Tone::Accent => (palette.current_ink, palette.accent_graphic),
        Tone::Success => (palette.success_ink, palette.success_graphic),
        Tone::Warning => (palette.warning_ink, palette.warning_graphic),
        Tone::Danger => (palette.danger_ink, palette.danger_graphic),
        Tone::Neutral => (palette.secondary_ink, palette.tertiary_ink),
    };
    shell::state_mark(label, ink, dot)
}

pub(super) fn caps_label(text: &str, palette: ShellPalette) -> Div {
    div()
        .font_family(MONO)
        .text_size(px(11.))
        .line_height(px(16.))
        .text_color(rgb(palette.secondary_ink))
        .child(text.to_uppercase())
}

pub(super) fn caps(text: &str, palette: ShellPalette) -> Div {
    div()
        .font_family(MONO)
        .text_size(px(11.))
        .line_height(px(16.))
        .text_color(rgb(palette.secondary_ink))
        .child(spoken(Role::Heading, text.to_owned(), text.to_uppercase()))
}

pub(super) use crate::gpui_view::spoken;

fn segmented(id: &'static str, label: &'static str) -> Stateful<Div> {
    div()
        .id(id)
        .role(Role::Group)
        .aria_label(label)
        .flex()
        .flex_wrap()
        .items_center()
        .gap_4()
}

/// One option of a text switch: the active one bold in accent ink over a 2pt accent underline.
fn segment(button: Stateful<Div>, active: bool, palette: ShellPalette) -> AnyElement {
    control_text(button, palette)
        .h(px(28.))
        .px_0()
        .py_0()
        .rounded_none()
        .border_0()
        .border_b_2()
        .border_color(if active {
            rgb(palette.accent_graphic).into()
        } else {
            gpui::transparent_black()
        })
        .text_size(px(13.))
        .font_weight(if active {
            FontWeight::BOLD
        } else {
            FontWeight::NORMAL
        })
        .text_color(rgb(if active {
            palette.current_ink
        } else {
            palette.secondary_ink
        }))
        .when(!active, |button| {
            button.hover(|style| style.text_color(rgb(palette.ink)))
        })
        .into_any_element()
}

fn backend_status(phase: &ui::ConnectionPhase) -> (&'static str, Tone) {
    match phase {
        ui::ConnectionPhase::Ready { .. } => ("Connected", Tone::Success),
        ui::ConnectionPhase::Connecting => ("Connecting", Tone::Warning),
        ui::ConnectionPhase::Reconnecting => ("Reconnecting", Tone::Warning),
        ui::ConnectionPhase::Disconnecting => ("Disconnecting", Tone::Warning),
        ui::ConnectionPhase::Failed(_) => ("Connection failed", Tone::Danger),
        ui::ConnectionPhase::Idle => ("Not connected", Tone::Neutral),
    }
}

fn hint(text: impl Into<gpui::SharedString>, palette: ShellPalette) -> Div {
    let text = text.into();
    div()
        .max_w(px(584.))
        .text_size(px(13.))
        .line_height(px(20.))
        .text_color(rgb(palette.secondary_ink))
        .child(spoken(Role::Label, text.clone(), text))
}

/// An opaque paper sheet that groups a page's rows.
fn paper(palette: ShellPalette) -> Div {
    shell::paper(column(), palette)
        .min_w_0()
        .px(px(28.))
        .py(px(20.))
}

pub(super) fn skill_comparison(source: &str, content: &str, palette: ShellPalette) -> Div {
    column()
        .w_full()
        .min_w_0()
        .gap_2()
        .p_3()
        .rounded(px(8.))
        .bg(rgb(palette.recess))
        .child(
            div()
                .debug_selector(|| "skill-source".into())
                .min_w_0()
                .whitespace_normal()
                .text_color(rgb(palette.ink))
                .font_weight(FontWeight::SEMIBOLD)
                .child(view::safe_text(source)),
        )
        .child(
            div()
                .debug_selector(|| "skill-instructions".into())
                .min_w_0()
                .whitespace_normal()
                .text_color(rgb(palette.secondary_ink))
                .child(if content.trim().is_empty() {
                    "Instructions not reported.".to_owned()
                } else {
                    view::safe_text(content)
                }),
        )
}

const LIVE_RELATED_PAGES: [(&str, &str, usize); 1] =
    [("settings-live-mac-setup", "Mac setup", 115)];

const PRIVACY_RELATED_PAGES: [(&str, &str, usize); 1] =
    [("settings-privacy-history", "Decision history", 94)];

fn related_rows(
    sender: &Sender<Action>,
    pages: &[(&'static str, &'static str, usize)],
    compact: bool,
    palette: ShellPalette,
) -> Div {
    pages.iter().fold(
        column().w_full().child(settings_pages::pref_heading(
            "Related pages",
            false,
            palette,
        )),
        |rows, &(id, label, screen)| {
            let sender = sender.clone();
            rows.child(settings_pages::pref_link_row(
                id.to_owned(),
                label,
                "",
                label,
                compact,
                palette,
                Rc::new(move || {
                    let _ = sender.try_send(Action::OpenScreen(screen));
                }),
            ))
        },
    )
}

const APP_RELATED_PAGES: [(&str, &str, management_console::Page); 2] = [
    (
        "settings-app-system-overview",
        "System overview",
        management_console::Page::Overview,
    ),
    (
        "settings-app-updates",
        "Updates",
        management_console::Page::Updates,
    ),
];

fn shortcut_controls(
    shortcuts: &ShortcutEditor,
    sender: &Sender<Action>,
    compact: bool,
    palette: ShellPalette,
) -> Div {
    let mut shortcut_actions = div().flex().flex_wrap().gap_2();
    for (label, action, enabled) in [
        (
            if shortcuts.recording() {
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
            shortcuts.can_unbind(),
        ),
        (
            "Use default",
            Action::ShortcutChange(keyboard::Change::Reset),
            shortcuts.can_use_default(),
        ),
    ] {
        shortcut_actions = shortcut_actions.child(if enabled {
            settings_pages::pref_option_button(
                {
                    let sender = sender.clone();
                    gpui_view::action_button(
                        label.into(),
                        label.into(),
                        label.into(),
                        None,
                        Rc::new(move || {
                            let _ = sender.try_send(action.clone());
                        }),
                    )
                },
                palette,
            )
            .into_any_element()
        } else {
            unavailable_control(format!("disabled-{label}"), label, label, palette)
                .into_any_element()
        });
    }
    let mut controls_group = column().w_full().px(px(8.)).child(settings_pages::pref_row(
        "Edit binding",
        ShortcutEditor::hint(true),
        compact,
        palette,
        shortcut_actions,
    ));
    if let Some(error) = shortcuts.error().or(shortcuts.notice()) {
        controls_group = controls_group.child(
            div()
                .pb(px(10.))
                .id("shortcut-binding-error")
                .debug_selector(|| "shortcut-binding-error".into())
                .role(Role::Alert)
                .text_size(px(14.))
                .text_color(rgb(palette.danger_ink))
                .child(view::safe_text(error)),
        );
    }
    controls_group
}

const WORKSPACE_SHORTCUTS: [&str; 4] = ["palette", "new", "settings", "focus-sheet"];

fn ordered_shortcuts(shortcuts: &ShortcutEditor) -> Vec<crate::shortcuts::Row> {
    let mut rows = shortcuts.rows(true);
    rows.sort_by_key(|row| {
        WORKSPACE_SHORTCUTS
            .iter()
            .position(|id| *id == row.id)
            .unwrap_or(WORKSPACE_SHORTCUTS.len())
    });
    rows
}

fn shortcut_section(
    shortcuts: &ShortcutEditor,
    sender: &Sender<Action>,
    compact: bool,
    palette: ShellPalette,
) -> Stateful<Div> {
    let mut list =
        column()
            .w_full()
            .child(settings_pages::pref_heading("Workspace", true, palette));
    let mut rest = column().w_full();
    for row in ordered_shortcuts(shortcuts) {
        let listed = WORKSPACE_SHORTCUTS.contains(&row.id);
        let name = if row.id == "new" {
            "New session"
        } else {
            row.label
        };
        let unassigned = row.chords.is_empty();
        let assignment = if unassigned {
            "Unassigned".to_owned()
        } else {
            row.chords.join(", ")
        };
        let label = format!("{name} · {assignment}");
        let row_sender = sender.clone();
        let id = row.id;
        let badge = div()
            .flex_none()
            .font_family(MONO)
            .text_size(px(13.))
            .px(px(8.))
            .py(px(4.))
            .rounded(px(6.))
            .bg(rgb(palette.recess))
            .border_1()
            .border_color(rgb(if row.selected && shortcuts.recording() {
                palette.accent_graphic
            } else {
                palette.divider
            }))
            .text_color(rgb(if unassigned {
                palette.secondary_ink
            } else {
                palette.ink
            }))
            .child(assignment);
        let button = gpui_view::action_button_with_body(
            format!("shortcut-{id}"),
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(16.))
                .w_full()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(15.))
                        .font_weight(if row.selected {
                            FontWeight::MEDIUM
                        } else {
                            FontWeight::NORMAL
                        })
                        .text_color(rgb(palette.ink))
                        .child(name),
                )
                .child(badge),
            label,
            Some(row.selected),
            Rc::new(move || {
                let _ = row_sender.try_send(Action::SelectShortcut(id));
            }),
        )
        .w_full()
        .min_h(px(if compact { 44. } else { 52. }))
        .px(px(8.))
        .py(px(8.))
        .flex()
        .items_center()
        .rounded(px(6.))
        .border_t_1()
        .border_color(rgb(palette.divider))
        .bg(if row.selected {
            rgb(palette.current).into()
        } else {
            gpui::transparent_black()
        })
        .shadow(Vec::new())
        .hover(move |style| {
            style.bg(rgb(if row.selected {
                palette.current
            } else {
                palette.hover
            }))
        });
        let under = row
            .selected
            .then(|| shortcut_controls(shortcuts, sender, compact, palette));
        if listed {
            list = list.child(button).children(under);
        } else {
            rest = rest.child(button).children(under);
        }
    }
    list = list
        .child(settings_pages::pref_heading("Live Control", false, palette))
        .child(settings_pages::pref_row(
            "Stop immediately",
            "Reserved for interrupting control.",
            compact,
            palette,
            div()
                .font_family(MONO)
                .text_size(px(13.))
                .text_color(rgb(palette.secondary_ink))
                .child("Esc twice"),
        ));
    let palette_sender = sender.clone();
    let related = column()
        .w_full()
        .child(settings_pages::pref_heading(
            "Related pages",
            false,
            palette,
        ))
        .child(settings_pages::pref_link_row(
            "settings-command-palette".to_owned(),
            "Command palette",
            "",
            "Command palette",
            compact,
            palette,
            Rc::new(move || {
                let _ = palette_sender.try_send(Action::OpenScreen(69));
            }),
        ));
    div()
        .id("settings-shortcuts")
        .scene_probe("settings-shortcuts")
        .role(Role::Group)
        .aria_label("Keyboard shortcuts")
        .flex()
        .flex_col()
        .w_full()
        .child(list)
        .child(
            settings_pages::PrefMore::new("shortcuts-more", vec![rest.into_any_element()], palette)
                .labelled("All commands"),
        )
        .child(related)
}

fn integration_related_rows(
    sender: &Sender<Action>,
    dots: Option<(bool, Action)>,
    compact: bool,
    palette: ShellPalette,
) -> Div {
    let link = |id: &str,
                label: &'static str,
                hint: &'static str,
                action_label: &'static str,
                action: fn() -> Action| {
        let sender = sender.clone();
        settings_pages::pref_link_row(
            id.to_owned(),
            label,
            hint,
            action_label,
            compact,
            palette,
            Rc::new(move || {
                let _ = sender.try_send(action());
            }),
        )
    };
    let no_value = |id: &'static str| {
        settings_pages::pref_value_badge(
            id,
            "Runtime sent no value",
            palette.secondary_ink,
            palette,
        )
    };
    let dots_control = match dots {
        Some((on, action)) => {
            let sender = sender.clone();
            settings_pages::pref_toggle_button(
                "settings-dots-switch".to_owned(),
                "Dots".to_owned(),
                on,
                true,
                palette,
                Rc::new(move || {
                    let _ = sender.try_send(action.clone());
                }),
            )
            .into_any_element()
        }
        None => no_value("settings-dots-unreported").into_any_element(),
    };
    column()
        .w_full()
        .child(settings_pages::pref_row(
            "Dots",
            "Show personal assistants in the workspace.",
            compact,
            palette,
            dots_control,
        ))
        .child(settings_pages::pref_heading("Browser", false, palette))
        .child(settings_pages::pref_row(
            "Browser profile",
            "Chosen on the machine when browser control starts.",
            compact,
            palette,
            settings_pages::pref_value_badge(
                "settings-browser-profile",
                "Set on the machine",
                palette.secondary_ink,
                palette,
            ),
        ))
        .child(link(
            "settings-saved-permissions",
            "Saved permissions",
            "Review access on this device.",
            "Review permissions",
            || Action::SettingsPage(61),
        ))
        .child(settings_pages::pref_heading(
            "Related pages",
            false,
            palette,
        ))
        .child(link(
            "settings-integrations-mcp",
            "MCP servers",
            "",
            "Manage MCP servers",
            || Action::System(management::Tab::Mcp),
        ))
        .child(link(
            "settings-integrations-dots",
            "Dots",
            "",
            "Manage Dots",
            || Action::System(management::Tab::Dots),
        ))
}

fn backend_choice(
    sender: &Sender<Action>,
    selected: Mode,
    focus: &gpui::FocusHandle,
    description: String,
    palette: ShellPalette,
) -> Stateful<Div> {
    let mut group = settings_pages::pref_segmented_group(
        "settings-backend-choice",
        Role::Group,
        "Backend",
        220.,
        palette,
    );
    for (mode, text, label) in [
        (Mode::Shared, "Shared", "Use a shared backend"),
        (Mode::Own, "Own", "Start my own backend"),
    ] {
        let chosen = mode == selected;
        let sender = sender.clone();
        let button = gpui_view::action_button(
            label.to_owned(),
            text.to_owned(),
            label.to_owned(),
            Some(chosen),
            Rc::new(move || {
                let _ = sender.try_send(Action::Mode(mode));
            }),
        );
        group = group.child(
            settings_pages::pref_segment_button(button, chosen, palette).when(chosen, |button| {
                button
                    .track_focus(focus)
                    .aria_description(description.clone())
            }),
        );
    }
    group
}

/// One reported fact: the label in secondary ink, the value in mono ink.
fn fact_row(label: &str, value: String, palette: ShellPalette) -> Div {
    div()
        .flex()
        .items_start()
        .gap_4()
        .min_w_0()
        .py(px(5.))
        .text_size(px(13.))
        .child(
            div()
                .w(px(220.))
                .flex_none()
                .text_color(rgb(palette.secondary_ink))
                .child(label.to_owned()),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .font_family(MONO)
                .text_size(px(12.5))
                .text_color(rgb(palette.ink))
                .child(value),
        )
}

fn caption(text: impl Into<gpui::SharedString>, palette: ShellPalette) -> Stateful<Div> {
    let text = text.into();
    spoken(Role::Label, text.clone(), text)
        .max_w(px(584.))
        .text_size(px(12.))
        .line_height(px(18.))
        .text_color(rgb(palette.secondary_ink))
}

fn page_column(_palette: ShellPalette) -> Div {
    column()
        .w_full()
        .max_w(px(1024.))
        .mx_auto()
        .px_6()
        .pt(px(24.))
        .pb(px(40.))
}

pub(super) fn page_title(text: &'static str, palette: ShellPalette) -> Div {
    div()
        .font_family(crate::fonts::SANS_FAMILY)
        .text_size(px(24.))
        .line_height(px(32.))
        .text_color(rgb(palette.ink))
        .child(text)
}

pub(super) fn page_head(kicker: &str, heading: &'static str, palette: ShellPalette) -> Div {
    gpui_view::page_title(kicker, heading, palette)
}

fn section_index(id: &'static str, title: &'static str, palette: ShellPalette) -> Stateful<Div> {
    column()
        .id(id)
        .scene_probe(id)
        .aria_label(title)
        .role(Role::Group)
        .flex_none()
        .w(px(202.))
        .min_h_0()
        .overflow_y_scroll()
        .gap_1()
        .p_2()
        .bg(rgb(palette.chrome))
        .border_r_1()
        .border_color(rgb(palette.divider))
        .child(caps(title, palette).px_2().py_3())
}

fn index_link(
    id: String,
    label: String,
    anchor: gpui::ScrollAnchor,
    palette: ShellPalette,
) -> Stateful<Div> {
    let keyboard = anchor.clone();
    div()
        .id(id.clone())
        .scene_probe(&id)
        .role(Role::Button)
        .aria_label(label.clone())
        .focusable()
        .tab_stop(true)
        .cursor_pointer()
        .flex_none()
        .truncate()
        .px_2()
        .py_2()
        .rounded(px(4.))
        .text_size(px(13.))
        .text_color(rgb(palette.secondary_ink))
        .child(label)
        .hover(move |style| style.bg(rgb(palette.hover)).text_color(rgb(palette.ink)))
        .focus_visible(move |style| style.shadow(shell::glow(palette)))
        .on_key_down(move |event, window, cx| {
            if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                keyboard.scroll_to(window, cx);
                cx.stop_propagation();
            }
        })
        .on_click(move |_, window, cx| {
            anchor.scroll_to(window, cx);
            cx.stop_propagation();
        })
}

fn flat_settings_section(
    id: &'static str,
    label: &'static str,
    first: bool,
    palette: ShellPalette,
    body: impl IntoElement,
) -> Stateful<Div> {
    div()
        .id(id)
        .scene_probe(id)
        .role(Role::Group)
        .aria_label(label)
        .flex()
        .flex_col()
        .w_full()
        .min_w_0()
        .child(settings_pages::pref_heading(label, first, palette))
        .child(body)
}

fn account_devices_section(
    mode: Mode,
    connection_status: &str,
    shared_endpoint: Option<&str>,
    pairing_active: Option<bool>,
    compact: bool,
    sender: Sender<Action>,
    palette: ShellPalette,
) -> Div {
    let backend_detail = match mode {
        Mode::Shared => match shared_endpoint {
            Some(endpoint) => format!("Shared backend · {}", view::safe_text(endpoint)),
            None => "Shared backend · managed discovery".to_owned(),
        },
        Mode::Own => "Own backend · private local runtime".to_owned(),
    };
    let pairing_detail = match pairing_active {
        Some(true) => "Pairing code active on this backend. Manage remote access in System tools.",
        Some(false) | None => "Manage remote access and paired devices in System tools.",
    };
    let link = |id: &str, label: &'static str, hint: &'static str, action: fn() -> Action| {
        let sender = sender.clone();
        settings_pages::pref_link_row(
            id.to_owned(),
            label,
            hint,
            label,
            compact,
            palette,
            Rc::new(move || {
                let _ = sender.try_send(action());
            }),
        )
    };
    let connection = column()
        .w_full()
        .child(settings_pages::pref_row(
            "Connection status",
            "This Desktop client and its backend.",
            compact,
            palette,
            settings_pages::pref_value_badge(
                "settings-account-connection",
                connection_status.to_owned(),
                palette.current_ink,
                palette,
            ),
        ))
        .child(settings_pages::pref_row(
            "Backend connection",
            backend_detail,
            compact,
            palette,
            settings_pages::pref_value_badge(
                "settings-account-backend",
                match mode {
                    Mode::Shared => "Shared",
                    Mode::Own => "Own",
                },
                palette.secondary_ink,
                palette,
            ),
        ));
    column()
        .w_full()
        .child(link(
            "settings-account-machine",
            "Machine & pairing",
            "Choose which machine to use.",
            || Action::SettingsPage(59),
        ))
        .child(settings_pages::pref_heading(
            "Related pages",
            false,
            palette,
        ))
        .child(link(
            "settings-account-manager",
            "Machine manager",
            "",
            || Action::OpenScreen(109),
        ))
        .child(link(
            "settings-account-providers",
            "Provider accounts",
            "",
            || Action::OpenScreen(103),
        ))
        .child(link(
            "settings-pair",
            "Pair a device",
            pairing_detail,
            || Action::System(management::Tab::RemotePairing),
        ))
        .child(settings_pages::PrefMore::new(
            "settings-account-connection-more",
            vec![connection.into_any_element()],
            palette,
        ))
}

fn control_text(button: Stateful<Div>, palette: ShellPalette) -> Stateful<Div> {
    button
        .flex()
        .items_center()
        .justify_center()
        .flex_none()
        .whitespace_nowrap()
        .text_size(px(13.))
        .line_height(px(16.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(rgb(palette.ink))
        .border_1()
        .focus_visible(|style| {
            style
                .border_color(rgb(palette.focus))
                .shadow(shell::glow(palette))
        })
}

/// An action as accent text with no frame or fill; hover tints the hit area.
fn secondary(button: Stateful<Div>, palette: ShellPalette) -> Stateful<Div> {
    shell::text_action(button, palette)
        .flex_none()
        .justify_center()
        .whitespace_nowrap()
        .font_weight(FontWeight::MEDIUM)
        .h(px(32.))
}

/// The leading action of a group: bold accent text with no frame or fill.
fn primary(button: Stateful<Div>, palette: ShellPalette) -> Stateful<Div> {
    secondary(button, palette).font_weight(FontWeight::BOLD)
}

fn ghost(button: Stateful<Div>, palette: ShellPalette) -> Stateful<Div> {
    control_text(button, palette)
        .h(px(32.))
        .px_3()
        .py_0()
        .rounded(px(8.))
        .border_color(gpui::transparent_black())
        .text_color(rgb(palette.secondary_ink))
        .hover(|style| style.bg(rgb(palette.hover)).text_color(rgb(palette.ink)))
}

/// A choice among siblings as plain text: the active one in bold accent ink, never a filled chip.
pub(super) fn choice(button: Stateful<Div>, active: bool, palette: ShellPalette) -> Stateful<Div> {
    control_text(button, palette)
        .h(px(28.))
        .px_2()
        .py_0()
        .rounded(px(6.))
        .text_size(px(12.))
        .font_family(crate::fonts::SANS_FAMILY)
        .border_color(gpui::transparent_black())
        .font_weight(if active {
            FontWeight::BOLD
        } else {
            FontWeight::NORMAL
        })
        .text_color(rgb(if active {
            palette.current_ink
        } else {
            palette.secondary_ink
        }))
        .when(!active, |button| {
            button.hover(|style| style.bg(rgb(palette.hover)).text_color(rgb(palette.ink)))
        })
}

fn unavailable_control(
    id: String,
    text: &str,
    label: &str,
    palette: ShellPalette,
) -> Stateful<Div> {
    control_text(
        gpui_view::disabled_button(id, text, label.to_owned()),
        palette,
    )
    .h(px(32.))
    .px_2()
    .py_0()
    .rounded(px(6.))
    .border_color(gpui::transparent_black())
    .text_color(rgb(palette.tertiary_ink))
}

pub(super) fn field_frame(field: AnyElement, palette: ShellPalette) -> Div {
    div()
        .w_full()
        .max_w(px(584.))
        .h(px(36.))
        .px_3()
        .flex()
        .items_center()
        .rounded(px(6.))
        .border_1()
        .border_color(rgb(palette.field_edge))
        .bg(rgb(palette.recess))
        .text_size(px(13.))
        .child(div().flex_1().min_w_0().child(field))
}

pub(super) fn search_frame(field: AnyElement, palette: ShellPalette) -> Div {
    field_frame(
        div()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(icons::icon(icons::Icon::Search, 16., palette.secondary_ink))
            .child(div().flex_1().min_w_0().child(field))
            .into_any_element(),
        palette,
    )
    .max_w_full()
    .debug_selector(|| "management-search".into())
}

fn session_status_tone(status: &str) -> shell::Tone {
    match status {
        "Waiting" => shell::Tone::Waiting,
        "Running" => shell::Tone::Running,
        _ => shell::Tone::Idle,
    }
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
        .rounded(px(8.))
        .overflow_hidden()
        .border_1()
        .border_color(rgb(colors.subtle))
        .bg(rgb(colors.sheet))
        .shadow(shell::paper_shadow(colors))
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
                .bg(rgb(colors.chrome))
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
                    .rounded(px(4.))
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
    } else if let management::PluginInventory::Loaded(entries) = inventory {
        for (index, entry) in entries.into_iter().enumerate() {
            panel = panel.child(
                column()
                    .gap_1()
                    .p_2()
                    .scene_probe(&format!("plugin-inventory-row-{index}"))
                    .debug_selector(move || format!("plugin-inventory-row-{index}"))
                    .child(title("Id"))
                    .child(view::safe_text(entry.id)),
            );
        }
    }
    panel.child(
        div()
            .id("plugin-inventory-note")
            .child(management::PLUGINS_NOTE),
    )
}

fn row_summary(details: &ui::DisplayValue) -> String {
    let ui::DisplayValue::List(items) = details else {
        return view::display(details);
    };
    let names = items
        .iter()
        .filter_map(|item| match item {
            ui::DisplayValue::Fields(fields) => fields.get("name").or_else(|| fields.get("id")),
            _ => None,
        })
        .map(view::display)
        .collect::<Vec<_>>();
    if names.len() == items.len() && !names.is_empty() {
        names.join(", ")
    } else {
        view::display(details)
    }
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
                    Loaded(entries) => Loaded(entries.clone()),
                    Empty => Empty,
                    Missing => Missing,
                    Failed => Failed,
                })
            }
        }
        let (fixture, cx) = cx.add_window_view(|_, _| {
            Fixture(management::PluginInventory::Loaded(vec![
                management::PluginEntry::id_only("synthetic-z"),
                management::PluginEntry::id_only("synthetic-a"),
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

    struct UpdateFixture {
        updates: ui::DesktopUpdates,
        focus: FocusHandle,
        actions: Sender<Action>,
    }
    impl Render for UpdateFixture {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            desktop_update_panel(
                &self.updates,
                &ui::ConnectionPhase::Idle,
                (false, false),
                &self.focus,
                self.actions.clone(),
                presentation::shell_palette("dark", true),
            )
        }
    }

    #[gpui::test]
    fn a_failed_install_shows_the_exchange_outcome_without_offering_a_restart(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::updates::InstallError;
        let (actions, sent) = async_channel::unbounded();
        let (fixture, cx) = cx.add_window_view(move |_, cx| UpdateFixture {
            updates: ui::DesktopUpdates {
                latest: Some(ui::DesktopUpdate {
                    version: "8.0.0".into(),
                    available: true,
                    release_url: "https://example.test/release".into(),
                    notes: String::new(),
                    desktop_artifacts_listed: true,
                }),
                ..Default::default()
            },
            focus: cx.focus_handle().tab_stop(true),
            actions,
        });
        for (failure, expected) in [
            (InstallError::Exchange, "The installed copy is unchanged."),
            (
                InstallError::Cli,
                "The previous Desktop application was restored.",
            ),
            (InstallError::Rollback, "Desktop could not be restored."),
        ] {
            gpui_view::spoken_log::take();
            fixture.update(cx, |panel, cx| {
                panel.updates.installing = true;
                panel.updates.error = None;
                cx.notify();
            });
            cx.run_until_parked();
            let labels = gpui_view::spoken_log::names();
            assert!(
                labels
                    .iter()
                    .any(|text| text == "Verifying and installing Desktop, terminal and runtime…")
            );
            assert!(cx.debug_bounds("desktop-update-error").is_none());
            assert!(cx.debug_bounds("finish-desktop-update").is_none());
            fixture.update(cx, |panel, cx| {
                panel.updates.finish_install(Err(failure.to_string()));
                cx.notify();
            });
            cx.run_until_parked();
            let labels = gpui_view::spoken_log::names();
            assert!(
                labels.iter().any(|text| text.contains(expected)),
                "{labels:?}"
            );
            assert!(
                !labels
                    .iter()
                    .any(|text| text.contains("Verifying and installing")
                        || text.starts_with("Installed v"))
            );
            assert!(cx.debug_bounds("desktop-update-result").is_some());
            assert!(cx.debug_bounds("desktop-update-error").is_some());
            assert!(cx.debug_bounds("finish-desktop-update").is_none());
            assert!(sent.try_recv().is_err());
        }
        fixture.update(cx, |panel, cx| {
            panel.updates.installing = true;
            panel.updates.error = None;
            panel
                .updates
                .finish_install(Ok("/synthetic/next.app".into()));
            cx.notify();
        });
        cx.run_until_parked();
        assert!(
            gpui_view::spoken_log::names()
                .iter()
                .any(|text| text == "Installed v8.0.0. Restart Desktop to finish.")
        );
        assert!(cx.debug_bounds("desktop-update-error").is_none());
        let restart = cx.debug_bounds("finish-desktop-update").unwrap();
        cx.simulate_click(restart.center(), Default::default());
        assert!(matches!(sent.try_recv(), Ok(Action::FinishDesktopUpdate)));
        assert!(sent.try_recv().is_err());
    }

    #[gpui::test]
    fn desktop_update_control_keeps_focus_and_prior_result_through_failure_and_retry(
        cx: &mut gpui::TestAppContext,
    ) {
        let (actions, sent) = async_channel::unbounded();
        let (fixture, cx) = cx.add_window_view(move |_, cx| UpdateFixture {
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
    fn a_connected_update_offers_an_explicit_disconnect_and_never_installs_by_itself(
        cx: &mut gpui::TestAppContext,
    ) {
        struct Fixture {
            focus: FocusHandle,
            actions: Sender<Action>,
        }
        impl Render for Fixture {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                desktop_update_panel(
                    &ui::DesktopUpdates {
                        latest: Some(ui::DesktopUpdate {
                            version: "8.0.0".into(),
                            available: true,
                            release_url: "https://example.test/release".into(),
                            notes: String::new(),
                            desktop_artifacts_listed: true,
                        }),
                        ..Default::default()
                    },
                    &ui::ConnectionPhase::Ready {
                        revision: 1,
                        version: "synthetic".into(),
                        pid: 7,
                    },
                    (false, false),
                    &self.focus,
                    self.actions.clone(),
                    presentation::shell_palette("dark", true),
                )
            }
        }
        let (actions, sent) = async_channel::unbounded();
        let (_, cx) = cx.add_window_view(move |_, cx| Fixture {
            focus: cx.focus_handle().tab_stop(true),
            actions,
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("install-desktop-update").is_none());
        assert!(sent.try_recv().is_err(), "rendering sends nothing");
        if crate::updates::supported() {
            let disconnect = cx
                .debug_bounds("update-disconnect")
                .expect("disconnect control");
            cx.simulate_click(disconnect.center(), Default::default());
            assert!(matches!(
                sent.try_recv(),
                Ok(Action::Intent(Intent::Disconnect))
            ));
        } else {
            assert!(cx.debug_bounds("update-disconnect").is_none());
        }
        assert!(sent.try_recv().is_err(), "no install was requested");
    }

    #[gpui::test]
    fn effort_drag_tracks_the_pointer_and_commits_only_one_catalog_stop(
        cx: &mut gpui::TestAppContext,
    ) {
        use gpui::{MouseButton, point};
        struct Fixture(Sender<Action>);
        impl Render for Fixture {
            fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                div().flex().w(px(480.)).child(effort_slider(
                    vec![None, Some("small".into()), Some("large".into())],
                    Some("small"),
                    self.0.clone(),
                    presentation::shell_palette("dark", true),
                    window,
                    cx,
                ))
            }
        }
        let (sender, actions) = async_channel::unbounded();
        let (_, cx) = cx.add_window_view(move |_, _| Fixture(sender));
        let track = cx.debug_bounds("effort-slider").unwrap();
        let center = track.center();
        cx.simulate_mouse_down(center, MouseButton::Left, Default::default());
        let midway = point(center.x + px(59.), center.y);
        cx.simulate_mouse_move(midway, MouseButton::Left, Default::default());
        let thumb = cx.debug_bounds("effort-thumb").unwrap();
        assert!(
            (thumb.center().x - midway.x).abs() < px(2.),
            "{thumb:?} at {midway:?}"
        );
        assert!(actions.is_empty());
        cx.simulate_mouse_up(
            point(track.right() + px(10.), center.y),
            MouseButton::Left,
            Default::default(),
        );
        assert!(matches!(actions.try_recv(), Ok(Action::Variant(Some(value))) if value == "large"));
        assert!(actions.is_empty());
        cx.simulate_keystrokes("home");
        assert!(matches!(actions.try_recv(), Ok(Action::Variant(None))));
    }

    #[gpui::test]
    fn session_display_choices_emit_explicit_keyboard_and_pointer_values(
        cx: &mut gpui::TestAppContext,
    ) {
        struct Fixture(Sender<Action>);
        impl Render for Fixture {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                session_display_choices(
                    presentation::Presentation::default(),
                    self.0.clone(),
                    presentation::shell_palette("dark", true),
                )
            }
        }

        let (sender, actions) = async_channel::unbounded();
        let (_, cx) = cx.add_window_view(move |_, _| Fixture(sender));
        for expected in [
            PresentationChange::Theme("system"),
            PresentationChange::Theme("light"),
            PresentationChange::Theme("dark"),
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
            ("theme-light", PresentationChange::Theme("light")),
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
    fn notification_cue_and_private_lock_screen_choices_dispatch_independent_preferences(
        cx: &mut gpui::TestAppContext,
    ) {
        struct Fixture(Sender<Action>);
        impl Render for Fixture {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                attention_choices(
                    preferences::Attention::default(),
                    self.0.clone(),
                    false,
                    presentation::shell_palette("dark", true),
                )
            }
        }
        let (sender, actions) = async_channel::unbounded();
        let (_, cx) = cx.add_window_view(move |_, _| Fixture(sender));
        cx.simulate_resize(gpui::size(px(384.), px(600.)));
        for (id, cue, title) in [
            ("attention-felt", preferences::AttentionCue::Felt, false),
            ("attention-glass", preferences::AttentionCue::Glass, false),
            ("attention-event", preferences::AttentionCue::Event, false),
            ("attention-title", preferences::AttentionCue::Event, true),
            ("attention-private", preferences::AttentionCue::Event, false),
        ] {
            let bounds = cx.debug_bounds(id).unwrap();
            assert!(bounds.left() >= px(0.) && bounds.right() <= px(384.));
            cx.simulate_click(bounds.center(), Default::default());
            let expected = preferences::Attention {
                cue,
                show_session_title: title,
                ..Default::default()
            };
            assert!(matches!(actions.try_recv(), Ok(Action::Attention(next)) if next == expected));
            assert!(actions.try_recv().is_err());
        }
        cx.update(|window, cx| window.focus_next(cx));
        cx.simulate_keystrokes("enter");
        assert!(matches!(actions.try_recv(), Ok(Action::Attention(_))));
        assert!(actions.try_recv().is_err());
    }

    #[gpui::test]
    fn attention_volume_uses_five_preset_segments_and_steppers_without_tiny_chip_cloud(
        cx: &mut gpui::TestAppContext,
    ) {
        struct Fixture {
            sender: Sender<Action>,
        }

        impl Render for Fixture {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                attention_volume_controls(
                    preferences::Attention {
                        enabled: true,
                        notifications: true,
                        sound: true,
                        volume: 0.35,
                        ..Default::default()
                    },
                    self.sender.clone(),
                    presentation::shell_palette("dark", true),
                )
            }
        }

        let (sender, actions) = async_channel::unbounded();
        let (_, cx) = cx.add_window_view(move |_, _| Fixture { sender });
        for id in [
            "volume-0",
            "volume-25",
            "volume-50",
            "volume-75",
            "volume-100",
        ] {
            assert!(cx.debug_bounds(id).is_some());
        }
        assert!(cx.debug_bounds("volume-5").is_none());
        assert!(cx.debug_bounds("volume-15").is_none());
        assert!(cx.debug_bounds("volume-35").is_none());

        let down = cx.debug_bounds("volume-down").unwrap();
        cx.simulate_click(down.center(), Default::default());
        assert!(matches!(
            actions.try_recv(),
            Ok(Action::Attention(next)) if (next.volume - 0.30).abs() < 0.001
        ));
        let up = cx.debug_bounds("volume-up").unwrap();
        cx.simulate_click(up.center(), Default::default());
        assert!(matches!(
            actions.try_recv(),
            Ok(Action::Attention(next)) if (next.volume - 0.40).abs() < 0.001
        ));
        let p75 = cx.debug_bounds("volume-75").unwrap();
        cx.simulate_click(p75.center(), Default::default());
        assert!(matches!(
            actions.try_recv(),
            Ok(Action::Attention(next)) if (next.volume - 0.75).abs() < 0.001
        ));
    }

    #[gpui::test]
    fn office_settings_flat_rows_preserve_actions_and_retry_recovery(
        cx: &mut gpui::TestAppContext,
    ) {
        struct Fixture {
            store: office::OfficeStore,
            sender: Sender<office::OfficeAction>,
        }

        impl Render for Fixture {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let tx = self.sender.clone();
                office_settings_rows(
                    &self.store,
                    false,
                    presentation::shell_palette("dark", true),
                    Rc::new(move |action| {
                        let _ = tx.try_send(action);
                    }),
                )
            }
        }

        let path = std::env::temp_dir().join("ycoding-office-test-nonexistent.json");
        let bubbles = office::OfficeStore::load(path.clone()).preferences.bubbles;
        let next_bubbles = match bubbles {
            office::OfficeBubbles::Off => "office-pref-bubbles-1",
            office::OfficeBubbles::Status => "office-pref-bubbles-2",
            office::OfficeBubbles::Excerpt => "office-pref-bubbles-0",
        };
        let mut store = office::OfficeStore::load(path);
        store.last_error = Some("Save failed".into());
        store.pending_preferences = Some(store.preferences.clone());
        let (sender, actions) = async_channel::unbounded();
        let (_, cx) = cx.add_window_view(move |_, _| Fixture { store, sender });

        for id in [
            "office-pref-start-view",
            "office-pref-labels",
            "office-pref-follow",
            "office-pref-bubbles",
            "office-pref-quality",
            "office-pref-more",
            "office-pref-retry",
        ] {
            assert!(cx.debug_bounds(id).is_some(), "missing {id}");
        }
        let labels = cx.debug_bounds("office-pref-labels").unwrap();
        assert!((f32::from(labels.size.width) - 40.).abs() <= 1.);
        assert!((f32::from(labels.size.height) - 23.).abs() <= 1.);
        cx.simulate_click(labels.center(), Default::default());
        assert!(matches!(
            actions.try_recv(),
            Ok(office::OfficeAction::ToggleLabels)
        ));
        assert!(cx.debug_bounds("office-pref-motion").is_none());
        let more = cx.debug_bounds("office-pref-more").unwrap();
        cx.simulate_click(more.center(), Default::default());
        assert!(cx.debug_bounds("office-pref-motion").is_some());
        let menu = cx.debug_bounds("office-pref-bubbles").unwrap();
        cx.simulate_click(menu.center(), Default::default());
        let option = cx.debug_bounds(next_bubbles).unwrap();
        cx.simulate_click(option.center(), Default::default());
        assert!(matches!(
            actions.try_recv(),
            Ok(office::OfficeAction::CycleBubbles)
        ));
        assert!(actions.try_recv().is_err());
        assert!(cx.debug_bounds(next_bubbles).is_none());
        let retry = cx.debug_bounds("office-pref-retry").unwrap();
        cx.simulate_click(retry.center(), Default::default());
        assert!(matches!(
            actions.try_recv(),
            Ok(office::OfficeAction::RetrySave)
        ));
    }

    #[gpui::test]
    fn the_workspaces_settings_page_gives_every_text_its_own_accessibility_id(
        cx: &mut gpui::TestAppContext,
    ) {
        struct Fixture(Sender<Action>);

        impl Render for Fixture {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                gpui_view::spoken_log::take();
                let dirs = ["/work/a/app", "/work/b/app"].map(|path| ui::Directory {
                    path: path.into(),
                    name: "app".into(),
                });
                workspace_settings_section(
                    WorkspaceSettingsInput {
                        connected: true,
                        session: None,
                        policy: None,
                        policy_error: None,
                        defaults: None,
                        session_busy: false,
                        draft_autonomy: None,
                        draft_goal: None,
                        draft_directory: None,
                        draft_locked: false,
                        directories: Some(&dirs),
                        directories_unavailable: None,
                        compact: false,
                    },
                    self.0.clone(),
                    presentation::shell_palette("dark", true),
                )
            }
        }

        let (sender, _actions) = async_channel::unbounded();
        let (_, cx) = cx.add_window_view(move |_, _| Fixture(sender));
        cx.run_until_parked();
        let ids = gpui_view::spoken_log::take();
        let shown = |text: &str| {
            let tail = format!("-{text}");
            ids.iter().filter(|id| id.ends_with(&tail)).count()
        };
        assert_eq!(shown("Server default workspace"), 2);
        assert_eq!(shown("app"), 2);
        let distinct: std::collections::HashSet<_> = ids.iter().collect();
        assert_eq!(distinct.len(), ids.len(), "{ids:?}");
    }

    #[gpui::test]
    fn workspace_settings_draft_binds_real_autonomy_and_directory_actions(
        cx: &mut gpui::TestAppContext,
    ) {
        struct Fixture {
            locked: bool,
            sender: Sender<Action>,
        }

        impl Render for Fixture {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let dirs = vec![
                    ui::Directory {
                        path: "/work/a".into(),
                        name: "Alpha".into(),
                    },
                    ui::Directory {
                        path: "/work/b".into(),
                        name: "Beta".into(),
                    },
                ];
                workspace_settings_section(
                    WorkspaceSettingsInput {
                        connected: true,
                        session: None,
                        policy: None,
                        policy_error: None,
                        defaults: None,
                        session_busy: false,
                        draft_autonomy: Some(ui::Autonomy::Manual),
                        draft_goal: Some("Draft parity objective"),
                        draft_directory: Some("/work/a"),
                        draft_locked: self.locked,
                        directories: Some(&dirs),
                        directories_unavailable: None,
                        compact: false,
                    },
                    self.sender.clone(),
                    presentation::shell_palette("dark", true),
                )
            }
        }

        let (sender, actions) = async_channel::unbounded();
        let (view, cx) = cx.add_window_view(move |_, _| Fixture {
            locked: false,
            sender,
        });
        assert!(cx.debug_bounds("settings-workspace-scope").is_some());
        assert!(cx.debug_bounds("settings-workspace-autonomy").is_some());
        assert!(cx.debug_bounds("settings-workspace-sandbox").is_some());
        assert!(cx.debug_bounds("settings-workspace-defer").is_some());

        let auto = cx.debug_bounds("workspace-autonomy-auto").unwrap();
        cx.simulate_click(auto.center(), Default::default());
        assert!(matches!(
            actions.try_recv(),
            Ok(Action::Autonomy(Some(ui::Autonomy::Auto)))
        ));

        let default = cx.debug_bounds("workspace-autonomy-default").unwrap();
        cx.simulate_click(default.center(), Default::default());
        assert!(matches!(actions.try_recv(), Ok(Action::Autonomy(None))));

        let choose = cx.debug_bounds("settings-workspace-choose-folder").unwrap();
        cx.simulate_click(choose.center(), Default::default());
        assert!(matches!(actions.try_recv(), Ok(Action::ChooseFolder)));

        let dir_b = cx.debug_bounds("settings-workspace-dir-1").unwrap();
        cx.simulate_click(dir_b.center(), Default::default());
        assert!(matches!(
            actions.try_recv(),
            Ok(Action::Directory(Some(path))) if path == "/work/b"
        ));

        let dir_default = cx.debug_bounds("settings-workspace-dir-default").unwrap();
        cx.simulate_click(dir_default.center(), Default::default());
        assert!(matches!(actions.try_recv(), Ok(Action::Directory(None))));

        let workspaces = cx.debug_bounds("settings-workspace").unwrap();
        cx.simulate_click(workspaces.center(), Default::default());
        assert!(matches!(
            actions.try_recv(),
            Ok(Action::Intent(Intent::Show(Page::Workspaces)))
        ));

        let models = cx.debug_bounds("settings-workspace-models").unwrap();
        cx.simulate_click(models.center(), Default::default());
        assert!(matches!(actions.try_recv(), Ok(Action::SettingsPage(54))));

        view.update(cx, |fixture, cx| {
            fixture.locked = true;
            cx.notify();
        });
        cx.update(|_, _| {});
        assert!(cx.debug_bounds("workspace-autonomy-auto").is_none());
        assert!(
            cx.debug_bounds("disabled-workspace-autonomy-auto")
                .is_some()
        );
        assert!(cx.debug_bounds("settings-workspace-dir-1").is_none());
        assert!(actions.try_recv().is_err());
    }

    #[gpui::test]
    fn workspace_settings_active_session_shows_live_policy_and_unavailable_dir_alert(
        cx: &mut gpui::TestAppContext,
    ) {
        struct Fixture {
            session: Option<ui::SessionRow>,
            policy: Option<crate::companion::SessionPolicy>,
            sender: Sender<Action>,
        }

        impl Render for Fixture {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let dirs = vec![ui::Directory {
                    path: "/work/a".into(),
                    name: "Alpha".into(),
                }];
                workspace_settings_section(
                    WorkspaceSettingsInput {
                        connected: true,
                        session: self.session.as_ref(),
                        policy: self.policy.as_ref(),
                        policy_error: None,
                        defaults: self.policy.is_some().then_some(ui::AutonomyModes([
                            ui::Autonomy::Manual,
                            ui::Autonomy::Manual,
                            ui::Autonomy::Manual,
                        ])),
                        session_busy: false,
                        draft_autonomy: None,
                        draft_goal: None,
                        draft_directory: self.session.is_none().then_some("/gone"),
                        draft_locked: false,
                        directories: Some(&dirs),
                        directories_unavailable: None,
                        compact: false,
                    },
                    self.sender.clone(),
                    presentation::shell_palette("dark", true),
                )
            }
        }

        let (sender, actions) = async_channel::unbounded();
        let (view, cx) = cx.add_window_view(move |_, _| Fixture {
            session: Some(ui::SessionRow {
                id: "ses_live".into(),
                title: "Parity work".into(),
                directory: Some("/work/a".into()),
                parent_id: None,
                origin: None,
                activity: 1,
                archived: false,
                removed: false,
                pinned: false,
                ordinary: true,
                status_known: true,
                running: true,
                waiting: false,
            }),
            policy: Some(crate::companion::SessionPolicy {
                configured_modes: None,
                goal: Some(("Ship workspace parity".into(), "active".into())),
                goal_accepted: Some(1_700_000_000_000),
                goal_request: None,
                revision: Some(3),
                permissions: "approve_for_me".into(),
                guardrails: "manual".into(),
                answers: "auto".into(),
                deferred: true,
                execution: ui::ExecutionMode::FullAccess,
            }),
            sender,
        });
        assert!(cx.debug_bounds("workspace-autonomy-auto").is_none());
        assert!(cx.debug_bounds("settings-workspace-dir-1").is_none());
        assert!(cx.debug_bounds("settings-workspace-sandbox").is_some());
        assert!(cx.debug_bounds("settings-workspace-defer").is_some());

        let policy_link = cx.debug_bounds("settings-workspace-policy").unwrap();
        cx.simulate_click(policy_link.center(), Default::default());
        assert!(matches!(
            actions.try_recv(),
            Ok(Action::Intent(Intent::Show(Page::Chat)))
        ));
        let goal_link = cx.debug_bounds("settings-workspace-goal").unwrap();
        cx.simulate_click(goal_link.center(), Default::default());
        assert!(matches!(
            actions.try_recv(),
            Ok(Action::Intent(Intent::Show(Page::Chat)))
        ));

        view.update(cx, |fixture, cx| {
            fixture.session = None;
            fixture.policy = None;
            cx.notify();
        });
        cx.update(|_, _| {});
        assert!(
            cx.debug_bounds("settings-workspace-dir-unavailable")
                .is_some()
        );
    }

    #[gpui::test]
    fn narrow_skill_comparison_keeps_the_entire_instruction_track_below_its_source(
        cx: &mut gpui::TestAppContext,
    ) {
        struct Comparison;
        impl Render for Comparison {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div().w(px(280.)).child(skill_comparison(
                    "project:release",
                    "Verify the complete release before publishing.",
                    presentation::shell_palette("dark", true),
                ))
            }
        }
        let (_, cx) = cx.add_window_view(|_, _| Comparison);
        let source = cx.debug_bounds("skill-source").unwrap();
        let instructions = cx.debug_bounds("skill-instructions").unwrap();
        assert!(instructions.origin.y >= source.bottom());
        assert!(instructions.size.width >= px(240.));
        assert!(instructions.right() <= px(280.));
    }

    #[gpui::test]
    fn agents_settings_surfaces_session_skills_conflicts_and_catalog_fallback(
        cx: &mut gpui::TestAppContext,
    ) {
        struct Fixture {
            system: Option<ui::SystemView>,
            catalog: Option<crate::slash::ComposerCatalog>,
            sender: Sender<Action>,
        }

        impl Render for Fixture {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                agents_settings_section(
                    AgentsSettingsInput {
                        settings: Some(&Read::Ready(ui::AgentSettings {
                            default_agent: "god".into(),
                            skills: true,
                            memory: true,
                        })),
                        notice: None,
                        writable: true,
                        has_session: true,
                        session_agent: Some("Architect".into()),
                        selected_session: Some("ses_a"),
                        system: self.system.as_ref(),
                        catalog: self.catalog.as_ref(),
                        compact: false,
                    },
                    self.sender.clone(),
                    presentation::shell_palette("dark", true),
                )
            }
        }

        let mut system = ui::SystemView {
            source: ui::ModelSource::Session("ses_a".into()),
            sections: std::collections::BTreeMap::new(),
            notices: Vec::new(),
            pairing: None,
            dots_attachment: None,
            dots_consent_binding: None,
        };
        let skill = |id: &str, name: &str, other: &str, state: &str| {
            ui::DisplayValue::Fields(std::collections::BTreeMap::from([
                ("id".into(), ui::DisplayValue::Text(id.into())),
                ("name".into(), ui::DisplayValue::Text(name.into())),
                ("state".into(), ui::DisplayValue::Text(state.into())),
                (
                    "conflicts".into(),
                    ui::DisplayValue::List(vec![ui::DisplayValue::Fields(
                        std::collections::BTreeMap::from([
                            ("type".into(), ui::DisplayValue::Text("skill".into())),
                            ("id".into(), ui::DisplayValue::Text(other.into())),
                        ]),
                    )]),
                ),
            ]))
        };
        system.sections.insert(
            "Agents".into(),
            ui::DisplayValue::List(vec![ui::DisplayValue::Fields(
                std::collections::BTreeMap::from([
                    ("id".into(), ui::DisplayValue::Text("arch".into())),
                    ("name".into(), ui::DisplayValue::Text("Architect".into())),
                ]),
            )]),
        );
        system.sections.insert(
            "Session skills".into(),
            ui::DisplayValue::List(vec![
                skill("project:release", "Release", "global:release", "active"),
                skill("global:release", "Release", "project:release", "active"),
                skill("dormant", "Dormant", "global:release", "inactive"),
            ]),
        );

        let (sender, actions) = async_channel::unbounded();
        let (view, cx) = cx.add_window_view(move |_, _| Fixture {
            system: Some(system),
            catalog: None,
            sender,
        });
        assert!(
            cx.debug_bounds("settings-agents-skill-activation")
                .is_some()
        );
        assert!(cx.debug_bounds("settings-agents-project-memory").is_some());
        let skills = cx.debug_bounds("settings-agents-skill-activation").unwrap();
        cx.simulate_click(skills.center(), Default::default());
        assert!(matches!(
            actions.try_recv(),
            Ok(Action::BackendSettingsChange(
                ui::BackendSettingsChange::SkillActivation(false)
            ))
        ));
        assert!(cx.debug_bounds("settings-agents-active-skill-0").is_none());
        let more = cx.debug_bounds("settings-agents-more").unwrap();
        cx.simulate_click(more.center(), Default::default());
        assert!(cx.debug_bounds("settings-agents-active-skill-0").is_some());
        assert!(cx.debug_bounds("settings-agents-active-skill-1").is_some());
        assert!(cx.debug_bounds("settings-agents-active-skill-2").is_none());
        assert!(cx.debug_bounds("settings-agents-skill-conflict").is_some());

        let resolve = cx
            .debug_bounds("settings-agents-skill-conflict-open")
            .unwrap();
        cx.simulate_click(resolve.center(), Default::default());
        assert!(matches!(
            actions.try_recv(),
            Ok(Action::System(management::Tab::AgentsSkills))
        ));

        let team = cx.debug_bounds("settings-agents-team").unwrap();
        cx.simulate_click(team.center(), Default::default());
        assert!(matches!(
            actions.try_recv(),
            Ok(Action::Intent(Intent::Show(Page::Team)))
        ));

        let workspace = cx.debug_bounds("settings-agents-workspace-row").unwrap();
        cx.simulate_click(workspace.center(), Default::default());
        assert!(matches!(actions.try_recv(), Ok(Action::SettingsPage(50))));

        view.update(cx, |fixture, cx| {
            fixture.system = None;
            fixture.catalog = Some(crate::slash::ComposerCatalog {
                agents: vec![crate::slash::CatalogAgent {
                    id: "builder".into(),
                    name: "Builder".into(),
                    mode: "primary".into(),
                    description: Some("Implements scoped edits.".into()),
                }],
                skills: vec![crate::slash::CatalogSkill {
                    slash: true,
                    id: "verify".into(),
                    name: "Verify".into(),
                    description: Some("Run targeted checks.".into()),
                }],
                ..Default::default()
            });
            cx.notify();
        });
        cx.update(|_, _| {});
        assert!(cx.debug_bounds("settings-agents-active-skill-0").is_none());
        assert!(cx.debug_bounds("settings-agents-catalog-agent-0").is_some());
        assert!(cx.debug_bounds("settings-agents-catalog-skill-0").is_some());
        assert!(cx.debug_bounds("settings-agents-skill-conflict").is_none());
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
            fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                session_library::render(session_library::LibraryInputs {
                    state: &self.state,
                    filter: LibraryFilter::default(),
                    pin_mode: false,
                    sender: &self.sender,
                    palette: presentation::shell_palette("dark", true),
                    search: None,
                    rail_search: None,
                    rail_query: "",
                    draft_directory: None,
                    viewport_width: f32::from(window.viewport_size().width),
                })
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
                        removed: false,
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
                        removed: false,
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
                        removed: false,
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
    fn sessions_overview_omits_cloud_dot_threads_while_dot_threads_overview_groups_pins_and_archives(
        cx: &mut gpui::TestAppContext,
    ) {
        struct SessionsOverviewFixture {
            state: State,
            sender: Sender<Action>,
        }

        impl Render for SessionsOverviewFixture {
            fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                session_library::render(session_library::LibraryInputs {
                    state: &self.state,
                    filter: LibraryFilter::default(),
                    pin_mode: false,
                    sender: &self.sender,
                    palette: presentation::shell_palette("dark", true),
                    search: None,
                    rail_search: None,
                    rail_query: "",
                    draft_directory: None,
                    viewport_width: f32::from(window.viewport_size().width),
                })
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
                    removed: false,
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

    #[gpui::test]
    fn system_account_and_update_rows_dispatch_existing_bindings(cx: &mut gpui::TestAppContext) {
        struct SystemFixture {
            sender: Sender<Action>,
            focus: FocusHandle,
        }

        impl Render for SystemFixture {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let palette = presentation::shell_palette("dark", true);
                column()
                    .gap_4()
                    .child(desktop_update_panel(
                        &ui::DesktopUpdates::default(),
                        &ui::ConnectionPhase::Ready {
                            revision: 1,
                            version: "synthetic".into(),
                            pid: 7,
                        },
                        (false, false),
                        &self.focus,
                        self.sender.clone(),
                        palette,
                    ))
                    .child(account_devices_section(
                        Mode::Shared,
                        "Connected",
                        None,
                        None,
                        false,
                        self.sender.clone(),
                        palette,
                    ))
            }
        }

        let (sender, actions) = async_channel::unbounded();
        let (_, view_cx) = cx.add_window_view(move |_, cx| SystemFixture {
            sender,
            focus: cx.focus_handle(),
        });

        let check_bounds = view_cx.debug_bounds("check-for-desktop-updates").unwrap();
        view_cx.simulate_click(check_bounds.center(), Default::default());
        assert!(matches!(
            actions.try_recv(),
            Ok(Action::Intent(Intent::CheckForUpdates))
        ));

        let pair_bounds = view_cx.debug_bounds("settings-pair").unwrap();
        view_cx.simulate_click(pair_bounds.center(), Default::default());
        assert!(matches!(
            actions.try_recv(),
            Ok(Action::System(management::Tab::RemotePairing))
        ));
    }

    #[gpui::test]
    fn sessions_panel_renders_tools_rail_recent_archived_removed_views_and_row_actions(
        cx: &mut gpui::TestAppContext,
    ) {
        struct Fixture {
            state: State,
            sender: Sender<Action>,
            filter: LibraryFilter,
        }

        impl Render for Fixture {
            fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                session_library::render(session_library::LibraryInputs {
                    state: &self.state,
                    filter: self.filter,
                    pin_mode: false,
                    sender: &self.sender,
                    palette: presentation::shell_palette("dark", true),
                    search: None,
                    rail_search: None,
                    rail_query: "",
                    draft_directory: None,
                    viewport_width: f32::from(window.viewport_size().width),
                })
            }
        }

        let mut state = State::default();
        state.connection.phase = ui::ConnectionPhase::Ready {
            revision: 9,
            version: "test".into(),
            pid: 1,
        };
        let active = ui::SessionRow {
            id: "ses_active".into(),
            title: "Release planning".into(),
            directory: Some("/work/alpha".into()),
            parent_id: None,
            origin: None,
            activity: 30,
            archived: false,
            removed: false,
            pinned: true,
            ordinary: true,
            status_known: true,
            running: true,
            waiting: false,
        };
        let other = ui::SessionRow {
            id: "ses_other".into(),
            title: "Bicycle assembly".into(),
            directory: Some("/work/beta".into()),
            parent_id: None,
            origin: None,
            activity: 20,
            archived: false,
            removed: false,
            pinned: false,
            ordinary: true,
            status_known: true,
            running: false,
            waiting: false,
        };
        let archived = ui::SessionRow {
            id: "ses_archived".into(),
            title: "Archived rollout".into(),
            directory: Some("/work/alpha".into()),
            parent_id: None,
            origin: None,
            activity: 10,
            archived: true,
            removed: false,
            pinned: false,
            ordinary: true,
            status_known: true,
            running: false,
            waiting: false,
        };
        state.chat.selected_session = Some(active.id.clone());
        state.chat.session = Some(active.clone());
        state.sessions = ui::Read::Ready(ui::AtRevision {
            revision: 9,
            value: ui::SessionPage {
                items: vec![active, other, archived],
                next: None,
            },
        });
        let (sender, actions) = async_channel::unbounded();
        let (_, view_cx) = cx.add_window_view(move |_, _| Fixture {
            state,
            sender,
            filter: LibraryFilter::default(),
        });

        assert!(view_cx.debug_bounds("session-library-rail").is_some());
        assert!(
            view_cx
                .debug_bounds("session-library-view-recent")
                .is_some()
        );
        assert!(
            view_cx
                .debug_bounds("session-library-view-archived")
                .is_some()
        );
        assert!(
            view_cx
                .debug_bounds("session-library-view-removed")
                .is_some()
        );
        assert!(view_cx.debug_bounds("session-library-scope").is_none());
        assert!(view_cx.debug_bounds("pin-mode").is_none());
        let more = view_cx.debug_bounds("session-library-more").unwrap();
        view_cx.simulate_click(more.center(), gpui::Modifiers::none());
        view_cx.run_until_parked();
        assert!(view_cx.debug_bounds("session-library-scope").is_some());
        assert!(view_cx.debug_bounds("pin-mode").is_some());
        assert!(
            view_cx
                .debug_bounds("session-library-group-running")
                .is_some()
        );
        assert!(
            view_cx
                .debug_bounds("session-library-group-recent")
                .is_some()
        );
        assert!(
            view_cx
                .debug_bounds("overview-session-ses_active")
                .is_some()
        );
        assert!(view_cx.debug_bounds("overview-session-ses_other").is_some());
        assert!(
            view_cx
                .debug_bounds("overview-session-ses_archived")
                .is_none()
        );
        assert!(view_cx.debug_bounds("session-manage-ses_active").is_some());
        assert!(view_cx.debug_bounds("session-manage-ses_other").is_some());
        assert!(view_cx.debug_bounds("session-open-ses_active").is_some());

        let manage_bounds = view_cx.debug_bounds("session-manage-ses_other").unwrap();
        view_cx.simulate_click(manage_bounds.center(), Default::default());
        assert!(matches!(
            actions.try_recv(),
            Ok(Action::ManageSessionRow {
                revision: 9,
                session_id,
            }) if session_id == "ses_other"
        ));

        let open_bounds = view_cx.debug_bounds("session-open-ses_other").unwrap();
        view_cx.simulate_click(open_bounds.center(), Default::default());
        assert!(matches!(
            actions.try_recv(),
            Ok(Action::Intent(Intent::SelectSession {
                revision: 9,
                session_id,
            })) if session_id == "ses_other"
        ));
    }

    #[gpui::test]
    fn sessions_panel_archived_view_exposes_authenticated_restore_and_preserves_scope(
        cx: &mut gpui::TestAppContext,
    ) {
        struct Fixture {
            state: State,
            sender: Sender<Action>,
            filter: LibraryFilter,
        }

        impl Render for Fixture {
            fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                session_library::render(session_library::LibraryInputs {
                    state: &self.state,
                    filter: self.filter,
                    pin_mode: false,
                    sender: &self.sender,
                    palette: presentation::shell_palette("dark", true),
                    search: None,
                    rail_search: None,
                    rail_query: "",
                    draft_directory: None,
                    viewport_width: f32::from(window.viewport_size().width),
                })
            }
        }

        let mut state = State::default();
        state.connection.phase = ui::ConnectionPhase::Ready {
            revision: 11,
            version: "test".into(),
            pid: 1,
        };
        let active = ui::SessionRow {
            id: "ses_active".into(),
            title: "Active alpha".into(),
            directory: Some("/work/alpha".into()),
            parent_id: None,
            origin: None,
            activity: 30,
            archived: false,
            removed: false,
            pinned: false,
            ordinary: true,
            status_known: true,
            running: true,
            waiting: false,
        };
        let other = ui::SessionRow {
            id: "ses_other".into(),
            title: "Active beta".into(),
            directory: Some("/work/beta".into()),
            parent_id: None,
            origin: None,
            activity: 20,
            archived: false,
            removed: false,
            pinned: false,
            ordinary: true,
            status_known: true,
            running: false,
            waiting: false,
        };
        let archived = ui::SessionRow {
            id: "ses_archived".into(),
            title: "Archived alpha".into(),
            directory: Some("/work/alpha".into()),
            parent_id: None,
            origin: None,
            activity: 10,
            archived: true,
            removed: false,
            pinned: false,
            ordinary: true,
            status_known: true,
            running: false,
            waiting: false,
        };
        state.chat.selected_session = Some(active.id.clone());
        state.chat.session = Some(active.clone());
        state.sessions = ui::Read::Ready(ui::AtRevision {
            revision: 11,
            value: ui::SessionPage {
                items: vec![active, other, archived],
                next: None,
            },
        });

        let (sender, actions) = async_channel::unbounded();
        let state_archived = state.clone();
        let (_, archived_cx) = cx.add_window_view(move |_, _| Fixture {
            state: state_archived,
            sender,
            filter: LibraryFilter::default().with_view(session_library::LibraryView::Archived),
        });
        assert!(
            archived_cx
                .debug_bounds("overview-session-ses_archived")
                .is_some()
        );
        assert!(
            archived_cx
                .debug_bounds("overview-session-ses_active")
                .is_none()
        );
        let restore_bounds = archived_cx
            .debug_bounds("session-restore-ses_archived")
            .unwrap();
        archived_cx.simulate_click(restore_bounds.center(), Default::default());
        assert!(matches!(
            actions.try_recv(),
            Ok(Action::Intent(Intent::ArchiveListed {
                revision: 11,
                session_id,
                archived: false,
            })) if session_id == "ses_archived"
        ));

        let mut removed_state = state.clone();
        if let ui::Read::Ready(page) = &mut removed_state.sessions {
            page.value.items.push(ui::SessionRow {
                id: "ses_removed".into(),
                title: "Removed alpha".into(),
                directory: Some("/work/alpha".into()),
                parent_id: None,
                origin: None,
                activity: 5,
                archived: true,
                removed: true,
                pinned: false,
                ordinary: true,
                status_known: true,
                running: false,
                waiting: false,
            });
        }
        let (sender_removed, actions_removed) = async_channel::unbounded();
        let (_, removed_cx) = cx.add_window_view(move |_, _| Fixture {
            state: removed_state,
            sender: sender_removed,
            filter: LibraryFilter::default().with_view(session_library::LibraryView::Removed),
        });
        assert!(
            removed_cx
                .debug_bounds("overview-session-ses_removed")
                .is_some()
        );
        assert!(
            removed_cx
                .debug_bounds("overview-session-ses_archived")
                .is_none()
        );
        assert!(
            removed_cx
                .debug_bounds("overview-session-ses_active")
                .is_none()
        );
        let removed_restore = removed_cx
            .debug_bounds("session-restore-ses_removed")
            .unwrap();
        removed_cx.simulate_click(removed_restore.center(), Default::default());
        assert!(matches!(
            actions_removed.try_recv(),
            Ok(Action::Intent(Intent::ArchiveListed {
                revision: 11,
                session_id,
                archived: false,
            })) if session_id == "ses_removed"
        ));

        let (sender_scope, _) = async_channel::unbounded();
        let (_, scoped_cx) = cx.add_window_view(move |_, _| Fixture {
            state,
            sender: sender_scope,
            filter: LibraryFilter::default().with_current_repo(true),
        });
        assert!(
            scoped_cx
                .debug_bounds("overview-session-ses_active")
                .is_some()
        );
        assert!(
            scoped_cx
                .debug_bounds("overview-session-ses_other")
                .is_none()
        );
        assert!(
            scoped_cx
                .debug_bounds("overview-session-ses_archived")
                .is_none()
        );
    }

    #[gpui::test]
    fn sessions_panel_narrow_viewport_toggles_reachable_tools_rail(cx: &mut gpui::TestAppContext) {
        struct NarrowFixture {
            state: State,
            sender: Sender<Action>,
            filter: LibraryFilter,
        }

        impl Render for NarrowFixture {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                session_library::render(session_library::LibraryInputs {
                    state: &self.state,
                    filter: self.filter,
                    pin_mode: false,
                    sender: &self.sender,
                    palette: presentation::shell_palette("dark", true),
                    search: None,
                    rail_search: None,
                    rail_query: "",
                    draft_directory: None,
                    viewport_width: 640.,
                })
            }
        }

        let mut state = State::default();
        state.connection.phase = ui::ConnectionPhase::Ready {
            revision: 12,
            version: "test".into(),
            pid: 1,
        };
        state.sessions = ui::Read::Ready(ui::AtRevision {
            revision: 12,
            value: ui::SessionPage {
                items: Vec::new(),
                next: None,
            },
        });
        let (sender, actions) = async_channel::unbounded();
        let closed_state = state.clone();
        let (_, closed_cx) = cx.add_window_view(move |_, _| NarrowFixture {
            state: closed_state,
            sender,
            filter: LibraryFilter::default(),
        });
        assert!(closed_cx.debug_bounds("session-library-rail").is_none());
        let toggle_bounds = closed_cx
            .debug_bounds("session-library-rail-toggle")
            .unwrap();
        closed_cx.simulate_click(toggle_bounds.center(), Default::default());
        assert!(matches!(
            actions.try_recv(),
            Ok(Action::SessionFilter(next)) if next.rail_open
        ));

        let (sender_open, _) = async_channel::unbounded();
        let (_, open_cx) = cx.add_window_view(move |_, _| NarrowFixture {
            state,
            sender: sender_open,
            filter: LibraryFilter::default().with_rail_open(true),
        });
        assert!(open_cx.debug_bounds("session-library-rail").is_some());
        assert!(
            open_cx
                .debug_bounds("session-library-screen-index")
                .is_some()
        );
    }

    #[gpui::test]
    fn sessions_panel_duplicate_titles_bind_actions_to_stable_session_id_and_revision(
        cx: &mut gpui::TestAppContext,
    ) {
        struct Fixture {
            state: State,
            sender: Sender<Action>,
            filter: LibraryFilter,
        }

        impl Render for Fixture {
            fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                session_library::render(session_library::LibraryInputs {
                    state: &self.state,
                    filter: self.filter,
                    pin_mode: false,
                    sender: &self.sender,
                    palette: presentation::shell_palette("dark", true),
                    search: None,
                    rail_search: None,
                    rail_query: "",
                    draft_directory: None,
                    viewport_width: f32::from(window.viewport_size().width),
                })
            }
        }

        let mut state = State::default();
        state.connection.phase = ui::ConnectionPhase::Ready {
            revision: 17,
            version: "test".into(),
            pid: 1,
        };
        let make = |id: &str, activity: u64, archived: bool| ui::SessionRow {
            id: id.into(),
            title: "Same title".into(),
            directory: Some("/work/alpha".into()),
            parent_id: None,
            origin: None,
            activity,
            archived,
            removed: false,
            pinned: false,
            ordinary: true,
            status_known: true,
            running: false,
            waiting: false,
        };
        state.sessions = ui::Read::Ready(ui::AtRevision {
            revision: 17,
            value: ui::SessionPage {
                items: vec![
                    make("ses_dup_1", 40, false),
                    make("ses_dup_2", 30, false),
                    make("ses_arch_1", 20, true),
                    make("ses_arch_2", 10, true),
                ],
                next: None,
            },
        });

        let (sender, actions) = async_channel::unbounded();
        let active_state = state.clone();
        let (_, active_cx) = cx.add_window_view(move |_, _| Fixture {
            state: active_state,
            sender,
            filter: LibraryFilter::default(),
        });
        let manage_bounds = active_cx.debug_bounds("session-manage-ses_dup_2").unwrap();
        active_cx.simulate_click(manage_bounds.center(), Default::default());
        assert!(matches!(
            actions.try_recv(),
            Ok(Action::ManageSessionRow {
                revision: 17,
                session_id,
            }) if session_id == "ses_dup_2"
        ));
        let open_bounds = active_cx.debug_bounds("session-open-ses_dup_2").unwrap();
        active_cx.simulate_click(open_bounds.center(), Default::default());
        assert!(matches!(
            actions.try_recv(),
            Ok(Action::Intent(Intent::SelectSession {
                revision: 17,
                session_id,
            })) if session_id == "ses_dup_2"
        ));

        let (sender_arch, actions_arch) = async_channel::unbounded();
        let (_, arch_cx) = cx.add_window_view(move |_, _| Fixture {
            state,
            sender: sender_arch,
            filter: LibraryFilter::default().with_view(session_library::LibraryView::Archived),
        });
        let restore_bounds = arch_cx.debug_bounds("session-restore-ses_arch_2").unwrap();
        arch_cx.simulate_click(restore_bounds.center(), Default::default());
        assert!(matches!(
            actions_arch.try_recv(),
            Ok(Action::Intent(Intent::ArchiveListed {
                revision: 17,
                session_id,
                archived: false,
            })) if session_id == "ses_arch_2"
        ));
    }
}

#[cfg(test)]
mod spoken_tests {
    use super::*;

    #[test]
    fn loose_text_is_exposed_with_the_role_it_is_given() {
        use gpui::{Element as _, IntoElement as _};
        for role in [Role::Heading, Role::Label] {
            assert_eq!(
                spoken(role, "Decision queue", "DECISION QUEUE")
                    .into_element()
                    .a11y_role(),
                Some(role)
            );
        }
    }

    #[test]
    fn a_settings_status_line_is_exposed_to_accessibility() {
        use gpui::{Element as _, IntoElement as _};
        let palette = presentation::shell_palette("dark", true);
        assert_eq!(
            caption("Manual keep awake is off.", palette)
                .into_element()
                .a11y_role(),
            Some(Role::Label)
        );
    }
}

pub(super) fn conversation_section(
    read: Result<&ui::ModelCatalog, String>,
    staged: Option<&ui::ModelChoice>,
    menu: bool,
    compact: bool,
    sender: &Sender<Action>,
    palette: ShellPalette,
) -> Div {
    let group =
        column()
            .w_full()
            .child(settings_pages::pref_heading("Conversation", true, palette));
    let catalog = match read {
        Ok(catalog) => catalog,
        Err(message) => {
            return group.child(
                div()
                    .id("settings-conversation-status")
                    .role(Role::Status)
                    .aria_label(message.clone())
                    .py_2()
                    .text_color(rgb(palette.tertiary_ink))
                    .child(message),
            );
        }
    };
    let choose = |id: String, label: String, selected: bool, action: Action| {
        let tx = sender.clone();
        gpui_view::action_button(
            id,
            label.clone(),
            label,
            Some(selected),
            Rc::new(move || {
                let _ = tx.try_send(action.clone());
            }),
        )
    };
    let pinned = staged.or(catalog.current.as_ref());
    let choice = pinned.or(catalog.default.as_ref());
    let item = choice.and_then(|choice| {
        catalog
            .items
            .iter()
            .find(|item| item.identity == choice.identity)
    });
    let name = item.map_or_else(|| "Auto".to_owned(), |item| view::safe_text(&item.name));
    let value = if pinned.is_none() && item.is_some() {
        format!("Auto · {name}")
    } else {
        name
    };
    let mut group = group.child(settings_pages::pref_row(
        "Default model",
        "Independent of the selected voice.",
        compact,
        palette,
        choose(
            "conversation-model".into(),
            format!("{value} \u{25be}"),
            menu,
            Action::ConversationMenu,
        ),
    ));
    if menu {
        let mut list = div()
            .id("conversation-model-list")
            .role(Role::Group)
            .aria_label("Models")
            .flex()
            .flex_col()
            .gap_1()
            .max_h(px(240.))
            .overflow_y_scroll()
            .child(choose(
                "conversation-model-auto".into(),
                "Auto".into(),
                pinned.is_none(),
                Action::ConversationAuto,
            ));
        for (index, item) in catalog
            .items
            .iter()
            .filter(|item| item.enabled || item.variant_only())
            .enumerate()
        {
            list = list.child(choose(
                format!("conversation-model-{index}"),
                view::safe_text(&item.name),
                pinned.is_some_and(|choice| choice.identity == item.identity),
                Action::ConversationModel(crate::model_picker::choose(
                    &catalog.items,
                    item,
                    None,
                    None,
                )),
            ));
        }
        group = group.child(list);
    }
    let variants = choice
        .zip(item)
        .and_then(|(choice, item)| view::variants(item, choice.profile.as_deref()))
        .unwrap_or_default();
    let mut efforts = settings_pages::pref_segmented_group(
        "conversation-reasoning",
        Role::Group,
        "Reasoning",
        230.,
        palette,
    );
    if let Some(choice) = choice {
        for variant in (!item.is_some_and(ui::ModelItem::variant_only))
            .then_some(None)
            .into_iter()
            .chain(variants.iter().cloned().map(Some))
        {
            let label = variant.clone().unwrap_or_else(|| "default".into());
            let selected = choice.variant == variant;
            efforts = efforts.child(settings_pages::pref_segment_button(
                choose(
                    format!("conversation-reasoning-{label}"),
                    label,
                    selected,
                    Action::ConversationModel(ui::ModelChoice {
                        identity: choice.identity.clone(),
                        profile: choice.profile.clone(),
                        variant,
                    }),
                ),
                selected,
                palette,
            ));
        }
    }
    let group = group.child(settings_pages::pref_row(
        "Reasoning",
        if variants.is_empty() {
            "The active model has no reasoning effort setting."
        } else {
            "Choose an effort for the active model."
        },
        compact,
        palette,
        if variants.is_empty() {
            div().child("—").into_any_element()
        } else {
            efforts.into_any_element()
        },
    ));
    let names = item
        .map(|item| {
            item.profiles
                .iter()
                .map(|profile| profile.name.clone())
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let mut profiles = Vec::new();
    if let Some(choice) = choice {
        for (index, profile) in std::iter::once(None)
            .chain(names.iter().cloned().map(Some))
            .enumerate()
        {
            let selected = choice.profile == profile;
            let label = profile
                .as_deref()
                .map_or_else(|| "default".to_owned(), view::safe_text);
            let sender = sender.clone();
            let action = Action::ConversationModel(ui::ModelChoice {
                identity: choice.identity.clone(),
                profile,
                variant: None,
            });
            let activate: Rc<dyn Fn()> = Rc::new(move || {
                let _ = sender.try_send(action.clone());
            });
            profiles.push((
                format!("conversation-profile-{index}"),
                label,
                selected,
                activate,
            ));
        }
    }
    let profile = profiles
        .iter()
        .find(|choice| choice.2)
        .map_or_else(|| "default".to_owned(), |choice| choice.1.clone());
    group.child(settings_pages::pref_row(
        "Provider profile",
        if names.is_empty() {
            "Not reported for the active model."
        } else {
            "Use this profile for new requests."
        },
        compact,
        palette,
        if names.is_empty() {
            div().child("—").into_any_element()
        } else {
            settings_pages::PrefMenu::new(
                "conversation-profile",
                "Provider profile",
                profile,
                profiles,
                palette,
            )
            .into_any_element()
        },
    ))
}

#[cfg(test)]
mod shortcut_section_tests {
    use super::*;

    #[test]
    fn workspace_shortcuts_list_settings_before_focus_view() {
        let shortcuts =
            ShortcutEditor::load(std::path::PathBuf::from("/nonexistent/shortcuts.json"));
        let ids: Vec<&str> = ordered_shortcuts(&shortcuts)
            .iter()
            .take(4)
            .map(|row| row.id)
            .collect();
        assert_eq!(ids, ["palette", "new", "settings", "focus-sheet"]);
    }

    struct Shortcuts {
        editor: ShortcutEditor,
        sender: Sender<Action>,
    }

    impl gpui::Render for Shortcuts {
        fn render(
            &mut self,
            _: &mut gpui::Window,
            _: &mut gpui::Context<Self>,
        ) -> impl gpui::IntoElement {
            let palette = presentation::shell_palette("dark", true);
            gpui_view::begin_frame(palette, false);
            shortcut_section(&self.editor, &self.sender, false, palette)
        }
    }

    #[gpui::test]
    fn selecting_a_shortcut_row_shows_its_controls_directly_below_it(
        cx: &mut gpui::TestAppContext,
    ) {
        let file = std::env::temp_dir().join(format!(
            "ycoding-desktop-shortcut-controls-{}.json",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&file);
        let (sender, actions) = async_channel::unbounded();
        let editor = ShortcutEditor::load(file);
        let (view, cx) = cx.add_window_view(move |_, _| Shortcuts { editor, sender });
        cx.simulate_resize(gpui::size(px(1200.), px(4000.)));
        cx.run_until_parked();
        for control in [
            "Record shortcut",
            "Unbind",
            "disabled-Unbind",
            "Use default",
            "disabled-Use default",
        ] {
            assert!(
                cx.debug_bounds(control).is_none(),
                "{control} before a selection"
            );
        }

        let choose = |cx: &mut gpui::VisualTestContext, row: &'static str| {
            let bounds = cx.debug_bounds(row).unwrap();
            cx.simulate_click(bounds.center(), gpui::Modifiers::none());
            let Ok(Action::SelectShortcut(action)) = actions.try_recv() else {
                panic!("{row} did not select its action");
            };
            view.update(cx, |page, cx| {
                page.editor.select(action);
                cx.notify();
            });
            cx.run_until_parked();
        };
        let below = |cx: &mut gpui::VisualTestContext,
                     row: &'static str,
                     next: &'static str,
                     unbind: &'static str| {
            let other = if unbind == "Unbind" {
                "disabled-Unbind"
            } else {
                "Unbind"
            };
            assert!(
                cx.debug_bounds(other).is_none(),
                "{other} is shown for {row}"
            );
            for control in ["Record shortcut", unbind, "disabled-Use default"] {
                let above = cx.debug_bounds(row).unwrap();
                let after = cx.debug_bounds(next).unwrap();
                let found = cx.debug_bounds(control);
                assert!(found.is_some(), "{control} is not shown for {row}");
                let found = found.unwrap();
                assert!(found.top() >= above.bottom(), "{control} above {row}");
                assert!(found.bottom() <= after.top(), "{control} past {next}");
            }
        };

        choose(cx, "shortcut-new");
        below(cx, "shortcut-new", "shortcut-settings", "Unbind");

        let record = cx.debug_bounds("Record shortcut").unwrap();
        cx.simulate_click(record.center(), gpui::Modifiers::none());
        assert!(matches!(actions.try_recv(), Ok(Action::RecordShortcut)));
        view.update(cx, |page, cx| {
            page.editor.start_recording();
            cx.notify();
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("Record shortcut").is_none());
        let stop = cx.debug_bounds("Stop recording").unwrap();
        assert!(stop.top() >= cx.debug_bounds("shortcut-new").unwrap().bottom());
        assert!(stop.bottom() <= cx.debug_bounds("shortcut-settings").unwrap().top());
        view.update(cx, |page, cx| {
            page.editor.stop_recording();
            cx.notify();
        });
        cx.run_until_parked();

        let more = cx.debug_bounds("shortcuts-more").unwrap();
        cx.simulate_click(more.center(), gpui::Modifiers::none());
        cx.run_until_parked();
        let rows = view.update(cx, |page, _| page.editor.rows(true));
        let rest: Vec<&str> = rows
            .iter()
            .filter(|row| !matches!(row.id, "palette" | "new" | "settings" | "focus-sheet"))
            .map(|row| row.id)
            .collect();
        let follows = |id: &str| -> &'static str {
            let next = rest[rest.iter().position(|row| *row == id).unwrap() + 1];
            Box::leak(format!("shortcut-{next}").into_boxed_str())
        };
        choose(cx, "shortcut-docs");
        below(cx, "shortcut-docs", follows("docs"), "disabled-Unbind");
        choose(cx, "shortcut-variants");
        let after = follows("variants");
        below(cx, "shortcut-variants", after, "Unbind");
        let new = cx.debug_bounds("shortcut-new").unwrap();
        let settings = cx.debug_bounds("shortcut-settings").unwrap();
        let palette = cx.debug_bounds("shortcut-palette").unwrap();
        assert_eq!(
            settings.top() - new.bottom(),
            new.top() - palette.bottom(),
            "controls stayed under New session"
        );

        view.update(cx, |page, cx| {
            page.editor.start_recording();
            page.editor.capture(
                &keyboard::KeyInput {
                    key: "n".into(),
                    meta: true,
                    ..Default::default()
                },
                true,
            );
            cx.notify();
        });
        cx.run_until_parked();
        let error = cx.debug_bounds("shortcut-binding-error").unwrap();
        assert!(error.top() >= cx.debug_bounds("shortcut-variants").unwrap().bottom());
        assert!(error.bottom() <= cx.debug_bounds(after).unwrap().top());
    }
}

#[cfg(test)]
mod integration_rows_tests {
    use super::*;

    struct Rows(Sender<Action>);

    impl gpui::Render for Rows {
        fn render(
            &mut self,
            _: &mut gpui::Window,
            _: &mut gpui::Context<Self>,
        ) -> impl gpui::IntoElement {
            let palette = presentation::shell_palette("dark", true);
            gpui_view::begin_frame(palette, false);
            integration_related_rows(&self.0, None, false, palette)
        }
    }

    #[gpui::test]
    fn integrations_links_the_mcp_servers_page(cx: &mut gpui::TestAppContext) {
        let (sender, actions) = async_channel::unbounded();
        let (_, cx) = cx.add_window_view(move |_, _| Rows(sender));
        cx.run_until_parked();

        let servers = cx.debug_bounds("settings-integrations-mcp").unwrap();
        cx.simulate_click(servers.center(), gpui::Modifiers::none());
        assert!(matches!(
            actions.try_recv(),
            Ok(Action::System(management::Tab::Mcp))
        ));
    }

    #[gpui::test]
    fn integrations_offers_dots_the_browser_profile_and_saved_permissions(
        cx: &mut gpui::TestAppContext,
    ) {
        let (sender, actions) = async_channel::unbounded();
        let (_, cx) = cx.add_window_view(move |_, _| Rows(sender));
        cx.run_until_parked();
        assert!(cx.debug_bounds("settings-browser-profile").is_some());

        let dots = cx.debug_bounds("settings-integrations-dots").unwrap();
        cx.simulate_click(dots.center(), gpui::Modifiers::none());
        assert!(matches!(
            actions.try_recv(),
            Ok(Action::System(management::Tab::Dots))
        ));

        let saved = cx.debug_bounds("settings-saved-permissions").unwrap();
        cx.simulate_click(saved.center(), gpui::Modifiers::none());
        assert!(matches!(actions.try_recv(), Ok(Action::SettingsPage(61))));
    }
}

#[cfg(test)]
mod backend_choice_tests {
    use super::*;

    struct Choice(Sender<Action>, gpui::FocusHandle);

    impl gpui::Render for Choice {
        fn render(
            &mut self,
            _: &mut gpui::Window,
            _: &mut gpui::Context<Self>,
        ) -> impl gpui::IntoElement {
            let palette = presentation::shell_palette("dark", true);
            gpui_view::begin_frame(palette, false);
            backend_choice(&self.0, Mode::Shared, &self.1, String::new(), palette)
        }
    }

    #[gpui::test]
    fn machine_and_pairing_offers_the_backend_as_one_shared_or_own_switch(
        cx: &mut gpui::TestAppContext,
    ) {
        let (sender, actions) = async_channel::unbounded();
        let (_, cx) = cx.add_window_view(move |_, cx| Choice(sender, cx.focus_handle()));
        cx.run_until_parked();
        let shared = cx.debug_bounds("Use a shared backend").unwrap();
        let own = cx.debug_bounds("Start my own backend").unwrap();
        assert_eq!(shared.origin.y, own.origin.y);
        cx.simulate_click(own.center(), gpui::Modifiers::none());
        assert!(matches!(actions.try_recv(), Ok(Action::Mode(Mode::Own))));
    }
}

#[cfg(test)]
mod app_page_tests {
    use super::*;

    #[test]
    fn app_and_diagnostics_links_to_the_system_overview_and_updates() {
        let targets: Vec<_> = APP_RELATED_PAGES
            .iter()
            .map(|(_, label, page)| (*label, page.screen_id()))
            .collect();
        assert_eq!(targets, [("System overview", 101), ("Updates", 111)]);
    }
}

#[cfg(test)]
mod conversation_section_tests {
    use super::*;

    struct Section(Sender<Action>);

    impl gpui::Render for Section {
        fn render(
            &mut self,
            _: &mut gpui::Window,
            _: &mut gpui::Context<Self>,
        ) -> impl gpui::IntoElement {
            let palette = presentation::shell_palette("dark", true);
            gpui_view::begin_frame(palette, false);
            let identity = ui::ModelIdentity {
                id: "scripted".into(),
                provider_id: "fixture".into(),
            };
            let catalog = ui::ModelCatalog {
                configured: Vec::new(),
                source: ui::ModelSource::Directory(None),
                items: vec![ui::ModelItem {
                    identity: identity.clone(),
                    name: "Scripted".into(),
                    enabled: true,
                    context_limit: 200_000,
                    variants: vec!["low".into(), "high".into()],
                    profiles: Vec::new(),
                    speed: None,
                }],
                current: Some(ui::ModelChoice {
                    identity,
                    profile: None,
                    variant: Some("low".into()),
                }),
                default: None,
                running: false,
                agents: Vec::new(),
                location_default: None,
            };
            conversation_section(Ok(&catalog), None, false, false, &self.0, palette)
        }
    }

    #[gpui::test]
    fn choosing_a_reasoning_effort_on_models_and_providers_asks_for_that_model_choice(
        cx: &mut gpui::TestAppContext,
    ) {
        let (sender, actions) = async_channel::unbounded();
        let (_, cx) = cx.add_window_view(move |_, _| Section(sender));
        cx.run_until_parked();
        let high = cx.debug_bounds("conversation-reasoning-high").unwrap();
        cx.simulate_click(high.center(), gpui::Modifiers::none());
        assert!(matches!(
            actions.try_recv(),
            Ok(Action::ConversationModel(choice))
                if choice.variant.as_deref() == Some("high") && choice.identity.id == "scripted"
        ));
    }
}

#[cfg(test)]
mod voice_card_control_tests {
    use super::{VoiceCard, voice_card};

    #[test]
    fn the_card_offers_setup_without_a_voice_and_no_second_play_while_playing() {
        assert_eq!(voice_card(true, false), VoiceCard::Setup);
        assert_eq!(voice_card(false, false), VoiceCard::Play);
        assert_eq!(voice_card(false, true), VoiceCard::Stop);
    }
}

#[cfg(test)]
mod row_summary_tests {
    use super::*;

    #[test]
    fn a_fact_list_shows_names_instead_of_a_record_dump() {
        let skill = |name: &str| {
            ui::DisplayValue::Fields(std::collections::BTreeMap::from([(
                "name".to_owned(),
                ui::DisplayValue::Text(name.to_owned()),
            )]))
        };
        assert_eq!(
            row_summary(&ui::DisplayValue::List(vec![
                skill("Skill A"),
                skill("Skill B")
            ])),
            "Skill A, Skill B"
        );
    }
}

#[cfg(test)]
mod related_rows_tests {
    use super::*;

    struct Rows(Sender<Action>);

    impl gpui::Render for Rows {
        fn render(
            &mut self,
            _: &mut gpui::Window,
            _: &mut gpui::Context<Self>,
        ) -> impl gpui::IntoElement {
            let palette = presentation::shell_palette("dark", true);
            gpui_view::begin_frame(palette, false);
            column()
                .child(related_rows(&self.0, &LIVE_RELATED_PAGES, false, palette))
                .child(related_rows(
                    &self.0,
                    &PRIVACY_RELATED_PAGES,
                    false,
                    palette,
                ))
        }
    }

    #[gpui::test]
    fn live_control_and_privacy_settings_link_their_related_pages(cx: &mut gpui::TestAppContext) {
        let (sender, actions) = async_channel::unbounded();
        let (_, cx) = cx.add_window_view(move |_, _| Rows(sender));
        cx.run_until_parked();
        for (id, screen) in [
            ("settings-live-mac-setup", 115),
            ("settings-privacy-history", 94),
        ] {
            let row = cx.debug_bounds(id).unwrap();
            cx.simulate_click(row.center(), gpui::Modifiers::none());
            assert!(matches!(actions.try_recv(), Ok(Action::OpenScreen(open)) if open == screen));
        }
    }
}

#[cfg(test)]
mod search_frame_tests {
    use super::*;
    use gpui::{Context, IntoElement, Render, TestAppContext, Window};

    struct Column;

    impl Render for Column {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .flex()
                .flex_col()
                .w(px(760.))
                .debug_selector(|| "search-column".into())
                .child(search_frame(
                    div().into_any_element(),
                    crate::presentation::shell_palette("dark", true),
                ))
        }
    }

    #[gpui::test]
    fn a_management_search_field_is_as_wide_as_the_list_under_it(cx: &mut TestAppContext) {
        let (_, cx) = cx.add_window_view(|_, _| Column);
        assert_eq!(
            cx.debug_bounds("management-search").unwrap().size.width,
            cx.debug_bounds("search-column").unwrap().size.width
        );
    }
}
