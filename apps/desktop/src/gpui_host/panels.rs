use gpui::{FontWeight, Stateful};

use super::*;
use presentation::ShellPalette;

const MONO: &str = "Menlo";

fn effort_slider(
    variants: Vec<String>,
    current: Option<&str>,
    sender: Sender<Action>,
    palette: ShellPalette,
    window: &mut Window,
    cx: &mut App,
) -> impl IntoElement {
    use gpui::{DispatchPhase, MouseButton, MouseMoveEvent, MouseUpEvent, canvas, relative};
    use std::cell::Cell;
    let stops = variants.len();
    let selected = current
        .and_then(|name| variants.iter().position(|v| v == name))
        .map_or(0, |i| i + 1);
    let drag = window
        .use_keyed_state("effort-drag", cx, |_, _| Rc::new(Cell::new(None::<f32>)))
        .read(cx)
        .clone();
    let fraction = drag.get().unwrap_or(selected as f32 / stops as f32);
    let active = (fraction * stops as f32).round() as usize;
    let labels = std::iter::once("default".to_string())
        .chain(variants.iter().map(|v| view::safe_text(v)))
        .collect::<Vec<_>>();
    let choose = Rc::new(move |index: usize| {
        let value = index.checked_sub(1).and_then(|i| variants.get(i)).cloned();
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
                .left(relative(i as f32 / stops as f32))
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

        let mut rows = column().gap(px(8.));
        for (mode, name, label) in [
            (Mode::Shared, "Shared backend", "Use a shared backend"),
            (Mode::Own, "Own backend", "Start my own backend"),
        ] {
            let selected = self.connection.mode == mode;
            let (state_label, state_tone) = if mode == active_mode {
                (status_label, status_tone)
            } else {
                ("Available", Tone::Neutral)
            };
            let sender = self.sender.clone();
            let identity = gpui_view::action_button_with_body(
                label.into(),
                column()
                    .gap(px(2.))
                    .child(
                        div()
                            .text_size(px(14.))
                            .line_height(px(22.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(palette.ink))
                            .child(name),
                    )
                    .child(
                        div()
                            .flex()
                            .child(state_text(state_label, state_tone, palette)),
                    ),
                label.into(),
                Some(selected),
                Rc::new(move || {
                    let _ = sender.try_send(Action::Mode(mode));
                }),
            )
            .min_w(px(168.))
            .flex_none()
            .rounded(px(6.))
            .font_weight(FontWeight::NORMAL)
            .when(selected, |button| {
                button
                    .track_focus(&self.mode_focus)
                    .aria_description(format!(
                        "{state_label}. {}",
                        match mode {
                            Mode::Own => "Closing Desktop stops its private backend.",
                            Mode::Shared => "Closing Desktop leaves its shared backend running.",
                        }
                    ))
            });
            let mut row = div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_3()
                .w_full()
                .pl(px(if selected { 13. } else { 16. }))
                .pr_3()
                .py_2()
                .when(selected, |row| {
                    row.border_l(px(3.))
                        .border_color(rgb(palette.accent_graphic))
                })
                .child(identity);
            if selected {
                if !matches!(phase, ui::ConnectionPhase::Disconnecting) && (!pending || changed) {
                    row = row.child(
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
                    row = row.child(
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
            }
            rows = rows.child(row);
        }

        let mut machine = column()
            .gap(px(12.))
            .child(hint("Choose where Desktop runs its Sessions.", palette))
            .child(rows);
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
            machine = machine
                .child(hint(
                    "Shared endpoint (leave blank for managed discovery)",
                    palette,
                ))
                .child(field_frame(field, palette));
        }
        machine = machine.child(caption(
            match active_mode {
                Mode::Own => "Closing Desktop stops its private backend.",
                Mode::Shared => "Closing Desktop leaves its shared backend running.",
            },
            palette,
        ));
        let backend = self.backend_settings_sections(&state, palette);
        machine = machine.child(backend.machine);

        let machine = settings_section("settings-machine", "Machine", palette, machine);
        let updates = settings_section(
            "settings-updates",
            "Updates",
            palette,
            desktop_update_panel(
                &state.desktop_update,
                &state.connection.phase,
                (
                    self.update_relaunch_blocked(),
                    self.update_relaunch.attempted(),
                ),
                &self.updates_focus,
                self.sender.clone(),
                palette,
            ),
        );
        let mut index = Vec::new();
        let mut link = |id: &'static str, label: &'static str, section: Stateful<Div>| {
            let anchor = if id == "settings-updates" {
                self.updates_anchor.clone()
            } else {
                gpui::ScrollAnchor::for_handle(self.settings_scroll.clone())
            };
            index.push(index_link(
                format!("jump-{id}"),
                label.to_owned(),
                anchor.clone(),
                palette,
            ));
            section.anchor_scroll(Some(anchor))
        };
        let mut page = column()
            .gap_4()
            .child(link("settings-machine", "Machine", machine))
            .child(link("settings-updates", "Updates", updates));
        let mut appearance = column()
            .gap(px(12.))
            .child(hint(
                "Light, dark, or system, and a color scheme. Display choices apply to every Session.",
                palette,
            ))
            .child(
                div().flex().child(
                    secondary(
                        self.button(
                            "open-appearance",
                            "Open Appearance",
                            None,
                            Action::OpenAppearance,
                        )
                        .track_focus(&self.settings_appearance_focus),
                        palette,
                    ),
                ),
            )
            .child(self.switch_row(
                "animations",
                "Motion",
                self.appearance.animations,
                true,
                Action::Presentation(PresentationChange::Animations(!self.appearance.animations)),
                palette,
            ));
        appearance = appearance.child(session_display_choices(
            self.appearance,
            self.sender.clone(),
            palette,
        ));
        page = page.child(link(
            "settings-appearance",
            "Appearance",
            settings_section("settings-appearance", "Appearance", palette, appearance),
        ));

        let mut attention_panel = column().gap(px(4.));
        if let Some(notice) = self.attention_output.authorization.notice() {
            attention_panel = attention_panel.child(hint(notice, palette));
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
            attention_panel = attention_panel.child(self.switch_row(
                label,
                label,
                value,
                enabled,
                Action::Attention(settings),
                palette,
            ));
        }
        let volume = (attention.volume * 100.).round().clamp(0., 100.) as u8;
        attention_panel = attention_panel.child(
            div()
                .pt_2()
                .child(hint(format!("Sound volume: {volume}%"), palette)),
        );
        if attention.enabled && attention.sound {
            let mut volumes = div()
                .id("attention-volume")
                .flex()
                .flex_wrap()
                .gap_1()
                .role(Role::Group)
                .aria_label("Sound volume");
            for step in (0..=100).step_by(5) {
                volumes = volumes.child(choice(
                    self.button(
                        format!("volume-{step}"),
                        format!("{step}%"),
                        Some(volume == step),
                        Action::Attention(preferences::Attention {
                            volume: f64::from(step) / 100.,
                            ..attention
                        }),
                    ),
                    volume == step,
                    palette,
                ));
            }
            attention_panel = attention_panel.child(volumes);
        }
        page = page.child(link(
            "settings-attention",
            "Attention",
            settings_section("settings-attention", "Attention", palette, attention_panel),
        ));

        let saved = &self.voice.prefs;
        page = page.child(link(
            "settings-voice",
            "Voice & audio",
            settings_section(
                "settings-voice",
                "Voice & audio",
                palette,
                column()
                    .gap(px(4.))
                    .child(
                        div()
                            .scene_probe("settings-voice-summary")
                            .text_color(rgb(palette.ink))
                            .child(format!(
                                "{} · {} · {} · {} · Sounds: {}",
                                saved.source.label(),
                                saved.voice().unwrap_or("No voice chosen"),
                                saved.persona.label(),
                                saved.speed.label(),
                                saved.cue.label()
                            )),
                    )
                    .child(
                        self.button(
                            "voice-lab-open",
                            "Voice & audio…",
                            None,
                            Action::Voice(voice::Action::Lab(super::voice_lab::Action::Open)),
                        )
                        .hover(move |style| style.bg(rgb(palette.hover))),
                    )
                    .child(hint(
                        match saved.source.cloud() {
                            Some(cloud) => format!(
                                "Session voice chat uses {} with {}. Previews play on this Mac; cloud previews ask first and send only a fixed sample line.",
                                cloud.label(),
                                saved.chat_voice()
                            ),
                            None => crate::voice_audio::LOCAL_ONLY_CHAT.to_owned(),
                        },
                        palette,
                    )),
            ),
        ));

        let mut shortcuts = column().gap(px(12.));
        let mut list = column().gap(px(2.));
        for row in self.shortcuts.rows(true) {
            let assignment = if row.chords.is_empty() {
                "Unassigned".to_owned()
            } else {
                row.chords.join(", ")
            };
            let label = format!("{} · {assignment}", row.label);
            let sender = self.sender.clone();
            let id = row.id;
            list = list.child(
                gpui_view::action_button_with_body(
                    format!("shortcut-{id}"),
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_3()
                        .w_full()
                        .child(
                            div()
                                .min_w_0()
                                .text_size(px(13.))
                                .text_color(rgb(palette.ink))
                                .child(row.label),
                        )
                        .child(
                            div()
                                .flex_none()
                                .font_family(MONO)
                                .text_size(px(12.))
                                .text_color(rgb(palette.secondary_ink))
                                .child(assignment),
                        ),
                    label,
                    Some(row.selected),
                    Rc::new(move || {
                        let _ = sender.try_send(Action::SelectShortcut(id));
                    }),
                )
                .w_full()
                .min_h(px(36.))
                .px_3()
                .py_1()
                .flex()
                .items_center()
                .rounded(px(6.))
                .font_weight(FontWeight::NORMAL)
                .when(row.selected, |button| button.bg(rgb(palette.current)))
                .hover(|style| {
                    style.bg(rgb(if row.selected {
                        palette.current
                    } else {
                        palette.hover
                    }))
                }),
            );
        }
        shortcuts = shortcuts
            .child(list)
            .child(caption(ShortcutEditor::hint(true), palette));
        let mut shortcut_actions = div().flex().flex_wrap().gap_2();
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
            shortcut_actions = shortcut_actions.child(if enabled {
                secondary(self.button(label, label, None, action), palette).into_any_element()
            } else {
                unavailable_control(format!("disabled-{label}"), label, label, palette)
                    .into_any_element()
            });
        }
        shortcuts = shortcuts.child(shortcut_actions);
        if let Some(error) = self.shortcuts.error() {
            shortcuts = shortcuts.child(
                div()
                    .text_size(px(13.))
                    .text_color(rgb(palette.danger_ink))
                    .child(view::safe_text(error)),
            );
        }
        page = page.child(link(
            "settings-shortcuts",
            "Keyboard shortcuts",
            settings_section(
                "settings-shortcuts",
                "Keyboard shortcuts",
                palette,
                shortcuts,
            ),
        ));

        page = page
            .child(link(
                "settings-models",
                "Models & Providers",
                settings_section(
                    "settings-models",
                    "Models & Providers",
                    palette,
                    div().flex().child(secondary(
                        self.button(
                            "settings-providers",
                            "Open providers",
                            None,
                            Action::System(management::Tab::Providers),
                        )
                        .track_focus(&self.settings_service_focus[0]),
                        palette,
                    )),
                ),
            ))
            .child(link(
                "settings-mcp",
                "MCP",
                settings_section(
                    "settings-mcp",
                    "MCP",
                    palette,
                    div().flex().child(secondary(
                        self.button(
                            "settings-mcp",
                            "Open MCP servers",
                            None,
                            Action::System(management::Tab::Mcp),
                        )
                        .track_focus(&self.settings_service_focus[1]),
                        palette,
                    )),
                ),
            ));
        if let Some(diagnostics) = backend.diagnostics {
            page = page.child(link("settings-diagnostics", "Diagnostics", diagnostics));
        }
        if let Some(permissions) = backend.permissions {
            page = page.child(link("settings-permissions", "Permissions", permissions));
        }
        let page = page.child(link(
            "settings-system",
            "System tools",
            settings_section(
                "settings-system",
                management::TITLE,
                palette,
                div().flex().flex_wrap().gap_2().children(
                    management::Tab::ALL
                        .into_iter()
                        .filter(|tab| tab.service().is_none())
                        .map(|tab| {
                            secondary(
                                self.button(tab.label(), tab.label(), None, Action::System(tab)),
                                palette,
                            )
                        }),
                ),
            ),
        ));
        div()
            .flex()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .when(window.viewport_size().width >= px(1100.), |body| {
                body.child(section_index("settings-index", "Settings", palette).children(index))
            })
            .child(
                div()
                    .id("settings-body")
                    .scene_probe("settings-body")
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.settings_scroll)
                    .child(
                        page_column(palette)
                            .gap_4()
                            .child(page_head("Preferences · Runtime", "Settings", palette))
                            .child(page.id("settings-card").scene_probe("settings-card")),
                    ),
            )
    }

    pub(super) fn focus_updates(&self, window: &mut Window, cx: &mut App) {
        if !self.updates_focus.is_focused(window) {
            window.focus(&self.updates_focus, cx);
            self.updates_anchor.scroll_to(window, cx);
        }
    }

    /// A setting row: the label, then `On / Off` as text with the current value bold in accent
    /// ink; the whole value is one switch.
    fn switch_row(
        &self,
        id: &str,
        label: &str,
        on: bool,
        enabled: bool,
        action: Action,
        palette: ShellPalette,
    ) -> Div {
        let value = div()
            .flex()
            .items_center()
            .gap_2()
            .font_family(MONO)
            .text_size(px(13.))
            .children([("On", on), ("Off", !on)].into_iter().enumerate().map(
                |(index, (word, active))| {
                    div()
                        .flex()
                        .gap_2()
                        .when(index > 0, |word| {
                            word.child(div().text_color(rgb(palette.divider)).child("/"))
                        })
                        .child(
                            div()
                                .text_color(rgb(if active {
                                    palette.accent_graphic
                                } else {
                                    palette.secondary_ink
                                }))
                                .when(active, |word| word.font_weight(FontWeight::BOLD))
                                .child(word),
                        )
                },
            ));
        let toggle = if enabled {
            let sender = self.sender.clone();
            gpui_view::action_button_with_body(
                id.into(),
                value,
                label.into(),
                Some(on),
                Rc::new(move || {
                    let _ = sender.try_send(action.clone());
                }),
            )
            .role(Role::Switch)
            .px_1()
            .py_0()
            .h(px(28.))
            .flex()
            .items_center()
            .rounded(px(6.))
            .font_weight(FontWeight::NORMAL)
            .hover(move |style| crate::gpui_host::shell::raise(style, palette))
            .focus_visible(|style| style.shadow(shell::glow(palette)))
            .into_any_element()
        } else {
            div()
                .id(format!("disabled-{id}"))
                .scene_probe(&format!("disabled-{id}"))
                .role(Role::Switch)
                .aria_label(format!("{label}, unavailable"))
                .px_1()
                .opacity(0.55)
                .child(value)
                .into_any_element()
        };
        div()
            .flex()
            .items_center()
            .gap_3()
            .min_h(px(36.))
            .child(
                div()
                    .w(px(200.))
                    .flex_none()
                    .text_size(px(14.))
                    .text_color(rgb(palette.secondary_ink))
                    .child(label.to_owned()),
            )
            .child(toggle)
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
        let refresh = div().flex().child(
            self.icon_button(
                "refresh-backend-settings",
                "Refresh backend settings",
                super::icons::Icon::Refresh,
                palette,
                Action::BackendSettingsRefresh,
            )
            .ml(px(-12.)),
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
                let toggle = value
                    .manual
                    .filter(|_| enabled && matches!(value.state.as_str(), "on" | "off"));
                let mut region = column().gap(px(4.)).child(match toggle {
                    Some(manual) => self.switch_row(
                        "manual-keep-awake",
                        "Manual keep awake",
                        manual,
                        true,
                        Action::BackendSettingsChange(BackendSettingsChange::KeepAwake(!manual)),
                        palette,
                    ),
                    None => div().min_h(px(36.)).flex().items_center().child(
                        div()
                            .text_size(px(14.))
                            .text_color(rgb(palette.ink))
                            .child("Keep machine awake"),
                    ),
                });
                region = region.child(caption(summary, palette));
                if let Some(message) = &value.message {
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

        let mut diagnostics = column().gap(px(12.));
        diagnostics = match &current.telemetry {
            Read::Ready(consent) => {
                let mut region = column().gap(px(8.)).child(
                    div()
                        .font_family(MONO)
                        .text_size(px(12.))
                        .text_color(rgb(palette.secondary_ink))
                        .child(match consent {
                            Some(true) => "Retention enabled",
                            Some(false) => "Retention disabled",
                            None => "Consent undecided",
                        }),
                );
                if enabled {
                    let mut actions = div().flex().flex_wrap().gap_2();
                    for (allow, label) in [
                        (true, "Allow latency diagnostics"),
                        (false, "Do not allow latency diagnostics"),
                    ] {
                        if *consent != Some(allow) {
                            actions = actions.child(secondary(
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
                    region = region.child(actions);
                }
                diagnostics.child(region)
            }
            Read::Failed(error) => diagnostics.child(hint(view::safe_text(error), palette)),
            _ => diagnostics,
        };
        match &current.samples {
            Read::Ready(samples) if samples.is_empty() => {
                diagnostics = diagnostics.child(hint("No latency samples reported.", palette))
            }
            Read::Ready(samples) => {
                diagnostics = diagnostics.child(
                    div().flex().child(secondary(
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
                    )),
                );
                if self.latency_log_open {
                    let mut list = column()
                        .scene_probe("latency-samples")
                        .id("latency-samples")
                        .max_h(px(160.))
                        .overflow_y_scroll()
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
                .gap(px(4.))
                .child(
                    div().flex().child(secondary(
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
                    )),
                )
                .when(self.monitoring_open, |section| {
                    section.child(
                        column()
                            .scene_probe("monitoring-log")
                            .id("monitoring-log")
                            .max_h(px(192.))
                            .overflow_y_scroll()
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
        let mut permissions = column().gap(px(8.));
        if state.chat.session.is_none() {
            permissions = permissions.child(div().flex().child(secondary(
                self.button(
                    "permission-folder",
                    "Choose working folder",
                    None,
                    Action::ChooseFolder,
                ),
                palette,
            )));
        }
        permissions = match &current.saved_permissions {
            Read::Ready(items) if items.is_empty() => {
                permissions.child(hint("No saved permissions.", palette))
            }
            Read::Ready(items) => {
                for (index, item) in items.iter().enumerate() {
                    let mut row = div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_3()
                        .min_h(px(36.))
                        .child(
                            div()
                                .min_w_0()
                                .font_family(MONO)
                                .text_size(px(12.))
                                .text_color(rgb(palette.ink))
                                .child(format!(
                                    "{} · {}",
                                    view::safe_text(&item.action),
                                    view::safe_text(&item.resource)
                                )),
                        );
                    if enabled {
                        row = row.child(ghost(
                            self.button(
                                format!("permission-remove-{index}"),
                                "Remove saved permission",
                                None,
                                Action::BackendSettingsChange(
                                    BackendSettingsChange::RemovePermission(item.id.clone()),
                                ),
                            ),
                            palette,
                        ));
                    }
                    permissions = permissions.child(row);
                }
                permissions
            }
            Read::Failed(error) => permissions.child(hint(view::safe_text(error), palette)),
            _ => permissions,
        };

        BackendSections {
            machine,
            diagnostics: Some(settings_section(
                "settings-diagnostics",
                "Diagnostics",
                palette,
                diagnostics,
            )),
            permissions: Some(settings_section(
                "settings-permissions",
                "Saved permissions",
                palette,
                permissions,
            )),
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
        sessions_panel_view(
            state,
            self.session_filter,
            self.pin_mode,
            &self.sender,
            palette,
            search,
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
            facts.push(format!("backend default {}", identity(&default.identity)));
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
        let facts = (!facts.is_empty()).then(|| {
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
                .child(facts.join("  ·  "))
                .when(staged.is_some(), |line| {
                    line.child(secondary(
                        self.button(
                            "default-model",
                            "Use server default",
                            None,
                            Action::DefaultModel,
                        ),
                        palette,
                    ))
                })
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
            panel = panel.child(option_row("effort").child(effort_slider(
                variants,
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
        let palette = presentation::shell_palette(self.appearance.theme, dark);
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
        let mut controls = body.controls.into_iter().peekable();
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
                    view::display(&row.details)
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
                                    .font_family("Geist Pixel")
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

fn sessions_panel_view(
    state: &State,
    session_filter: usize,
    pin_mode: bool,
    sender: &Sender<Action>,
    palette: ShellPalette,
    search: Option<AnyElement>,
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
    let icon_control =
        |id: &str, label: &str, glyph: icons::Icon, pressed: Option<bool>, action: Action| {
            let sender = sender.clone();
            gpui_view::action_button_with_body(
                id.into(),
                icons::icon(glyph, 16., palette.ink),
                label.into(),
                pressed,
                Rc::new(move || {
                    let _ = sender.try_send(action.clone());
                }),
            )
            .tooltip(icons::hint(label, palette))
            .flex()
            .items_center()
            .justify_center()
            .flex_none()
            .size(px(32.))
            .p_0()
            .rounded(px(6.))
            .hover(move |style| crate::gpui_host::shell::raise(style, palette))
        };
    let mut panel = page_column(palette).gap(px(16.));
    let Some((page, actionable_revision)) =
        view::displayable_at(&state.sessions, &state.connection)
    else {
        return panel.child(page_title("Sessions", palette)).child(hint(
            view::unavailable(&state.sessions, "Sessions"),
            palette,
        ));
    };
    let items = page
        .items
        .iter()
        .filter(|row| view::session_listed(row))
        .collect::<Vec<_>>();
    let labels = ["All", "Waiting", "Running", "Idle", "Unknown"];
    let session_filter = session_filter.min(labels.len() - 1);

    let new_chat = if actionable_revision.is_some() {
        primary(
            button(
                "overview-new".into(),
                "New Chat".into(),
                None,
                Action::Intent(Intent::NewChat),
            ),
            palette,
        )
    } else {
        unavailable_control("overview-new".into(), "New Chat", "New Chat", palette)
    };
    panel = panel.child(
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap_3()
            .pb_2()
            .child(page_title("Sessions", palette))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(icon_control(
                        "pin-mode",
                        "Edit pins",
                        icons::Icon::Pin,
                        Some(pin_mode),
                        Action::PinMode,
                    ))
                    .child(secondary(
                        button(
                            "overview-workspaces".into(),
                            "Open Workspaces".into(),
                            None,
                            Action::Intent(Intent::Show(Page::Workspaces)),
                        ),
                        palette,
                    ))
                    .child(new_chat),
            ),
    );

    let mut filters = segmented("session-status-filters", "Session status");
    for (index, label) in labels.into_iter().enumerate() {
        let count = items
            .iter()
            .filter(|row| index == 0 || view::session_status(row) == label)
            .count();
        let active = index == session_filter;
        let filter = sender.clone();
        let option = gpui_view::action_button(
            format!("session-status-{label}"),
            label.into(),
            format!("{label} ({count})"),
            Some(active),
            Rc::new(move || {
                let _ = filter.try_send(Action::SessionFilter(index));
            }),
        )
        .child(
            div()
                .ml_1()
                .font_family(MONO)
                .text_size(px(11.))
                .text_color(rgb(palette.secondary_ink))
                .child(count.to_string()),
        );
        filters = filters.child(segment(option, active, palette));
    }
    if let Some(search) = search {
        let find = if actionable_revision.is_some() {
            icon_control(
                "search-sessions",
                "Search Sessions",
                icons::Icon::Search,
                None,
                Action::Search,
            )
        } else {
            gpui_view::disabled_button("search-sessions".into(), "", "Search Sessions".into())
                .flex()
                .items_center()
                .justify_center()
                .flex_none()
                .size(px(32.))
                .p_0()
                .child(icons::icon(icons::Icon::Search, 16., palette.tertiary_ink))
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
                        .child(field_frame(search, palette).max_w_full()),
                )
                .child(find),
        );
    }
    panel = panel.child(
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap_3()
            .child(filters)
            .child(caps(
                &format!(
                    "{} loaded · {} pinned",
                    items.len(),
                    items.iter().filter(|row| row.pinned).count()
                ),
                palette,
            )),
    );

    let mut list = column()
        .id("sessions-list")
        .gap(px(2.))
        .rounded(px(8.))
        .p_2()
        .border_1()
        .border_color(rgb(palette.divider))
        .bg(rgb(palette.chrome));
    let mut empty = true;
    for row in items
        .into_iter()
        .filter(|row| session_filter == 0 || view::session_status(row) == labels[session_filter])
    {
        empty = false;
        let status = view::session_status(row);
        let label = if pin_mode {
            view::pin_label(row)
        } else {
            view::safe_text(&row.title)
        };
        let activate: Option<Rc<dyn Fn()>> = actionable_revision.map(|revision| {
            let intent = if pin_mode {
                view::pin_intent(revision, row)
            } else {
                Intent::SelectSession {
                    revision,
                    session_id: row.id.clone(),
                }
            };
            let sender = sender.clone();
            Rc::new(move || {
                let _ = sender.try_send(Action::Intent(intent.clone()));
            }) as Rc<dyn Fn()>
        });
        let directory = row.directory.as_deref().map(view::safe_text);
        let body = div()
            .flex()
            .items_center()
            .gap_3()
            .w_full()
            .min_w_0()
            .child(session_signal(status, palette))
            .child(
                column()
                    .flex_1()
                    .min_w_0()
                    .gap(px(2.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(14.))
                                    .line_height(px(20.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .child(view::safe_text(&row.title)),
                            )
                            .when(row.origin.as_deref() == Some("dots-executor"), |header| {
                                header.child(gpui_view::dots_origin_badge(&row.id, palette))
                            }),
                    )
                    .when_some(directory, |column, directory| {
                        column.child(
                            div()
                                .truncate()
                                .font_family(MONO)
                                .text_size(px(12.))
                                .line_height(px(16.))
                                .text_color(rgb(palette.secondary_ink))
                                .child(directory),
                        )
                    }),
            )
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap_3()
                    .font_family(MONO)
                    .text_size(px(12.))
                    .when(row.pinned, |tail| {
                        tail.child(
                            div()
                                .debug_selector(|| format!("overview-pinned-{}", row.id))
                                .flex()
                                .items_center()
                                .justify_center()
                                .size(px(22.))
                                .child(icons::icon(icons::Icon::Pin, 16., palette.secondary_ink)),
                        )
                    })
                    .when(pin_mode, |tail| {
                        tail.child(div().text_color(rgb(palette.ink)).child(if row.pinned {
                            "Unpin"
                        } else {
                            "Pin"
                        }))
                    })
                    .child(shell::state_label(
                        status,
                        session_status_tone(status),
                        palette,
                    )),
            );
        list = list.child(list_row(
            format!("overview-session-{}", row.id),
            body,
            label,
            pin_mode.then_some(row.pinned),
            activate,
            palette,
        ));
    }
    if empty {
        list = list.child(div().px_3().child(hint("No Sessions found.", palette)));
    }
    panel = panel.child(list);
    if let Some(cursor) = &page.next {
        panel = panel.child(
            div()
                .flex()
                .child(if let Some(revision) = actionable_revision {
                    secondary(
                        button(
                            "overview-more".into(),
                            "Load more Sessions".into(),
                            None,
                            Action::Intent(Intent::MoreSessions {
                                revision,
                                cursor: cursor.clone(),
                            }),
                        ),
                        palette,
                    )
                } else {
                    unavailable_control(
                        "overview-more".into(),
                        "Load more Sessions",
                        "Load more Sessions",
                        palette,
                    )
                }),
        );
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
                    .child(format!("Installed v{}. {detail}", release.version)),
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
                    .child("Verifying and installing Desktop, terminal and runtime…"),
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
                .child(view::safe_text(error)),
        );
    }
    panel
}

fn session_display_choices(
    appearance: presentation::Presentation,
    sender: Sender<Action>,
    palette: ShellPalette,
) -> Div {
    use presentation::{CompanionLaunch, Grouping};
    let mut panel = column().gap(px(12.));
    type Choices = &'static [(&'static str, &'static str, PresentationChange)];
    let groups: [(&str, Choices); 5] = [
        (
            "Theme",
            &[
                (
                    "theme-system",
                    "System",
                    PresentationChange::Theme("system"),
                ),
                (
                    "theme-light",
                    "Daylight",
                    PresentationChange::Theme("light"),
                ),
                ("theme-dark", "Dark", PresentationChange::Theme("dark")),
            ],
        ),
        (
            "Large pastes",
            &[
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
            &[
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
            &[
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
            &[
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
    ];
    for (name, options) in groups {
        let mut choices = div()
            .id(name)
            .role(Role::RadioGroup)
            .aria_label(name)
            .flex()
            .flex_wrap()
            .gap_2();
        for &(id, label, change) in options {
            let sender = sender.clone();
            let active = change.apply(appearance) == appearance;
            choices = choices.child(
                choice(
                    gpui_view::action_button(
                        id.into(),
                        label.into(),
                        label.into(),
                        Some(active),
                        Rc::new(move || {
                            let _ = sender.try_send(Action::Presentation(change));
                        }),
                    )
                    .role(Role::RadioButton),
                    active,
                    palette,
                )
                .max_w_full(),
            );
        }
        panel = panel.child(
            column()
                .gap(px(6.))
                .child(caps(name, palette))
                .child(choices),
        );
    }
    panel
}

struct BackendSections {
    machine: Div,
    diagnostics: Option<Stateful<Div>>,
    permissions: Option<Stateful<Div>>,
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

pub(super) fn caps(text: &str, palette: ShellPalette) -> Div {
    div()
        .font_family(MONO)
        .text_size(px(11.))
        .line_height(px(16.))
        .text_color(rgb(palette.secondary_ink))
        .child(text.to_uppercase())
}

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
    div()
        .max_w(px(584.))
        .text_size(px(13.))
        .line_height(px(20.))
        .text_color(rgb(palette.secondary_ink))
        .child(text.into())
}

/// An opaque paper sheet that groups a page's rows.
fn paper(palette: ShellPalette) -> Div {
    shell::paper(column(), palette)
        .min_w_0()
        .px(px(28.))
        .py(px(20.))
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

fn caption(text: impl Into<gpui::SharedString>, palette: ShellPalette) -> Div {
    div()
        .max_w(px(584.))
        .text_size(px(12.))
        .line_height(px(18.))
        .text_color(rgb(palette.secondary_ink))
        .child(text.into())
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
        .font_family("Geist Pixel")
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

fn settings_section(
    id: &'static str,
    label: &'static str,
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
        .min_w_0()
        .gap(px(12.))
        .p(px(20.))
        .rounded(px(8.))
        .bg(shell::sheen(palette))
        .shadow(shell::paper_shadow(palette))
        .border_1()
        .border_color(rgb(palette.divider))
        .child(
            div()
                .font_family("Geist Pixel")
                .text_size(px(18.))
                .line_height(px(28.))
                .text_color(rgb(palette.ink))
                .child(label),
        )
        .child(body)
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
        .font_family("Geist Pixel")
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

fn session_status_tone(status: &str) -> shell::Tone {
    match status {
        "Waiting" => shell::Tone::Waiting,
        "Running" => shell::Tone::Running,
        _ => shell::Tone::Idle,
    }
}

fn session_signal(status: &str, palette: ShellPalette) -> Div {
    let slot = div()
        .size(px(16.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center();
    match status {
        "Waiting" => slot.child(
            div()
                .size(px(10.))
                .rounded_full()
                .bg(rgb(palette.warning_graphic)),
        ),
        "Running" => slot.child(
            div()
                .size(px(12.))
                .rounded_full()
                .border_2()
                .border_color(rgb(palette.accent_graphic)),
        ),
        "Idle" => slot.child(
            div()
                .size(px(6.))
                .rounded_full()
                .bg(rgb(palette.secondary_ink)),
        ),
        _ => slot.child(
            div()
                .size(px(8.))
                .rounded_full()
                .border_1()
                .border_color(rgb(palette.secondary_ink)),
        ),
    }
}

fn list_row(
    id: String,
    body: Div,
    label: String,
    pressed: Option<bool>,
    activate: Option<Rc<dyn Fn()>>,
    palette: ShellPalette,
) -> Stateful<Div> {
    let row = match activate {
        Some(activate) => gpui_view::action_button_with_body(id, body, label, pressed, activate),
        None => div()
            .scene_probe(&id)
            .debug_selector(|| id.clone())
            .id(id)
            .role(Role::Button)
            .aria_label(format!("{label}, unavailable"))
            .opacity(0.6)
            .child(body),
    };
    row.w_full()
        .min_h(px(48.))
        .px_3()
        .py_2()
        .flex()
        .items_center()
        .gap_3()
        .rounded(px(8.))
        .font_weight(FontWeight::NORMAL)
        .text_color(rgb(palette.ink))
        .border_1()
        .border_color(gpui::transparent_black())
        .when(pressed == Some(true), |row| {
            row.bg(rgb(palette.current))
                .border_color(rgb(palette.accent_line))
        })
        .hover(|style| {
            style
                .bg(rgb(palette.hover))
                .border_color(rgb(palette.subtle))
        })
        .focus_visible(|style| {
            style
                .border_color(rgb(palette.focus))
                .shadow(shell::glow(palette))
        })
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
                    presentation::shell_palette("dark", true),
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
                    vec!["small".into(), "large".into()],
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
                    None,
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
    fn sessions_overview_omits_cloud_dot_threads_while_dot_threads_overview_groups_pins_and_archives(
        cx: &mut gpui::TestAppContext,
    ) {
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
                    None,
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
}
