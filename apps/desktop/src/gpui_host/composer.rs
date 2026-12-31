use super::*;

const PICK_FILES: usize = 100;
const CATALOG_OFFLINE_NOTE: &str = "Model list offline. You can still type.";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct MenuItemSpec {
    screen: usize,
    label: &'static str,
    icon: icons::Icon,
    divider_before: bool,
}

fn composer_placeholder(stopping: bool) -> &'static str {
    if stopping {
        "Steer or add a message…"
    } else {
        "Message YCoding…"
    }
}

fn model_menu_providers<'a>(ids: impl Iterator<Item = &'a str>) -> Vec<&'a str> {
    let mut providers = Vec::new();
    for id in ids {
        if !providers.contains(&id) {
            providers.push(id);
        }
    }
    providers
}

fn popup_width(id: usize, viewport_width: f32) -> f32 {
    let desired: f32 = if id == 36 { 248. } else { 207. };
    desired.min((viewport_width - 18.).max(0.))
}

fn composer_menu_note_44(catalog_failed: bool, connected: bool) -> &'static str {
    if catalog_failed {
        CATALOG_OFFLINE_NOTE
    } else if connected {
        "Workspace connected"
    } else {
        "Waiting for workspace connection"
    }
}

fn popup_menu_items(id: usize, live: bool) -> Vec<MenuItemSpec> {
    let item = |screen, label, icon| MenuItemSpec {
        screen,
        label,
        icon,
        divider_before: false,
    };
    let meeting = if live {
        (24, "Open live meeting")
    } else {
        (23, "Start a meeting")
    };
    match id {
        34 => vec![
            item(20, "Artifacts", icons::Icon::Copy),
            item(19, "Rollout scenarios", icons::Icon::Chart),
            item(18, "Open 3D example", icons::Icon::Cube),
            item(7, "Projects", icons::Icon::Folder),
        ],
        36 => vec![
            item(18, "Show a 3D example", icons::Icon::Microphone),
            item(31, "Open Live Control", icons::Icon::Microphone),
            if live {
                item(26, "Ask about meeting", icons::Icon::Microphone)
            } else {
                item(meeting.0, meeting.1, icons::Icon::Microphone)
            },
            MenuItemSpec {
                screen: 56,
                label: "Voice & audio",
                icon: icons::Icon::Lines,
                divider_before: true,
            },
        ],
        37 => vec![
            item(meeting.0, meeting.1, icons::Icon::Lines),
            item(31, "Live Control", icons::Icon::Pointer),
            item(28, "Voice & audio", icons::Icon::Sliders),
        ],
        38 => vec![
            item(4, "Sessions", icons::Icon::Chat),
            item(7, "Projects", icons::Icon::Folder),
            item(5, "Activity", icons::Icon::Activity),
            item(13, "Running", icons::Icon::Terminal),
            item(22, "Review", icons::Icon::Check),
            item(21, "Changes", icons::Icon::Changes),
            item(14, "Context", icons::Icon::PieChart),
            item(16, "Usage", icons::Icon::Chart),
            item(6, "Settings", icons::Icon::Sliders),
            item(20, "Artifacts", icons::Icon::Copy),
        ],
        _ => Vec::new(),
    }
}

#[derive(Clone, Copy)]
struct MoreState {
    page: Page,
    sessions_open: bool,
    inspector_open: bool,
    tab: crate::companion::Tab,
    files: Option<crate::files::Screen>,
    review: bool,
    usage: bool,
    quick: Option<shell::quick_panel::Kind>,
}

impl MoreState {
    fn active(self, screen: usize) -> bool {
        use crate::{companion::Tab, files::Screen};
        use shell::quick_panel::Kind;
        match self.page {
            Page::Sessions => return screen == 4,
            Page::Projects => return screen == 7,
            Page::Settings => return screen == 6,
            Page::Chat => {}
            _ => return false,
        }
        match self.quick {
            Some(Kind::Sessions) => return screen == 4,
            Some(Kind::Settings) => return screen == 6,
            None => {}
        }
        if screen == 4 {
            return self.sessions_open;
        }
        if !self.inspector_open {
            return false;
        }
        if self.usage {
            return screen == 16;
        }
        match self.tab {
            Tab::Activity => screen == 5,
            Tab::Running => screen == 13,
            Tab::Context => screen == 14,
            Tab::Review => false,
            Tab::Changes => match self.files {
                None => screen == 21,
                Some(Screen::CompareRevisions) if self.review => screen == 22,
                Some(Screen::ArtifactViewer) => screen == 20,
                _ => false,
            },
        }
    }
}

fn chevron_down(color: u32) -> impl IntoElement {
    gpui::canvas(
        |_, _, _| (),
        move |bounds, (), window, _| {
            let origin = bounds.origin;
            let p = |x: f32, y: f32| origin + gpui::point(px(x), px(y));
            let mut path = gpui::PathBuilder::stroke(px(1.2));
            path.move_to(p(2.5, 4.));
            path.line_to(p(6., 7.5));
            path.line_to(p(9.5, 4.));
            if let Ok(built) = path.build() {
                window.paint_path(built, rgb(color));
            }
        },
    )
    .flex_none()
    .size(px(12.))
}

fn popup_divider(palette: presentation::ShellPalette) -> Div {
    div()
        .h(px(1.))
        .mx(px(3.))
        .my(px(5.))
        .bg(rgb(palette.divider))
}

fn popup_note(text: String, palette: presentation::ShellPalette) -> Div {
    div()
        .px(px(12.))
        .py(px(8.))
        .text_size(px(14.))
        .line_height(px(21.))
        .text_color(rgb(palette.secondary_ink))
        .child(text)
}

fn popup_row(
    sender: Sender<Action>,
    id: String,
    icon: icons::Icon,
    label: String,
    chosen: Option<bool>,
    action: Action,
    palette: presentation::ShellPalette,
) -> gpui::Stateful<Div> {
    let active = chosen == Some(true);
    let check = active.then(|| {
        div()
            .ml_auto()
            .flex_none()
            .scene_probe(&format!("menu-check-{id}"))
            .child(icons::icon(icons::Icon::Check, 16., palette.accent_graphic))
    });
    let text_ink = if active {
        palette.current_ink
    } else {
        palette.ink
    };
    let icon_ink = if active {
        palette.accent_graphic
    } else {
        palette.secondary_ink
    };
    let hover_fill = shell::alpha(
        if palette.daylight() {
            0x000000
        } else {
            0xffffff
        },
        0.05,
    );
    let body = div()
        .flex()
        .items_center()
        .gap(px(12.))
        .min_w_0()
        .w_full()
        .child(div().flex_none().child(icons::icon(icon, 16., icon_ink)))
        .child(
            div()
                .min_w_0()
                .text_size(px(14.5))
                .font_weight(gpui::FontWeight::MEDIUM)
                .text_color(rgb(text_ink))
                .child(label.clone()),
        )
        .children(check);
    gpui_view::action_button_with_body(
        id,
        body,
        label,
        chosen,
        Rc::new(move || {
            let _ = sender.try_send(action.clone());
        }),
    )
    .w_full()
    .min_h(px(41.))
    .px(px(14.))
    .py(px(9.))
    .flex()
    .items_center()
    .justify_start()
    .rounded(px(10.))
    .when(!active, |button| {
        button.hover(move |style| style.bg(hover_fill))
    })
    .focus_visible(move |style| style.bg(hover_fill).shadow(shell::glow(palette)))
}

fn attach_row(sender: Sender<Action>, palette: presentation::ShellPalette) -> gpui::Stateful<Div> {
    popup_row(
        sender,
        "choose-files".into(),
        icons::Icon::Clip,
        "Attach a file".into(),
        None,
        Action::ComposerMenu(PICK_FILES),
        palette,
    )
}

fn destination_action(menu: usize, screen: usize) -> Action {
    if menu == 38 {
        Action::WorkspaceTool(screen)
    } else if menu == 37 && screen == 31 {
        Action::Live(live_control::Action::Toggle)
    } else {
        Action::ComposerDestination(screen)
    }
}

fn model_menu_rows(
    sender: &Sender<Action>,
    auto: bool,
    new_chat: bool,
    providers: Vec<(String, String)>,
    palette: presentation::ShellPalette,
) -> (Vec<gpui::Stateful<Div>>, gpui::Stateful<Div>) {
    let auto_row = popup_row(
        sender.clone(),
        "model-menu-auto".into(),
        icons::Icon::Cpu,
        "Auto".into(),
        Some(auto),
        if new_chat {
            Action::DefaultModel
        } else {
            Action::AutoModel
        },
        palette,
    );
    let rows = std::iter::once(auto_row)
        .chain(providers.into_iter().map(|(id, name)| {
            popup_row(
                sender.clone(),
                format!("model-menu-provider-{id}"),
                icons::Icon::Cpu,
                name,
                None,
                Action::ProviderModels(id),
                palette,
            )
        }))
        .collect();
    let custom = popup_row(
        sender.clone(),
        "model-menu-custom".into(),
        icons::Icon::Plus,
        "Custom model".into(),
        None,
        Action::CustomModel(false),
        palette,
    );
    (rows, custom)
}

impl Desktop {
    pub(super) fn composer(
        &self,
        palette: presentation::ShellPalette,
        focused: bool,
        anchor: &CompletionAnchor,
        inline: bool,
    ) -> AnyElement {
        let tx = self.sender.clone();
        let card = self
            .composer_in(palette, focused, inline)
            .drag_over::<gpui::ExternalPaths>(move |style, _, _, _| {
                style
                    .border_color(rgb(palette.focus))
                    .bg(rgb(palette.hover))
            })
            .on_drop(move |paths: &gpui::ExternalPaths, _, _| {
                let _ = tx.try_send(Action::Input(InputEvent::FilesDropped(
                    paths.paths().to_vec(),
                )));
            });
        let mut dock = column().relative().flex_none().w_full().gap_2();
        if !self.draft.evidence.is_empty() {
            dock = dock.child(self.evidence_tray(palette));
        }
        if !self.thumbnails.is_empty() {
            dock = dock.child(self.image_tray(palette));
        }
        dock = dock.child(glow::around(card, self.glow, palette));
        let anchor = anchor.clone();
        dock.child(
            gpui::canvas(
                move |bounds, window, _| {
                    anchor.set(Some((bounds, window.content_mask().bounds)));
                },
                |_, (), _, _| {},
            )
            .absolute()
            .inset_0(),
        )
        .into_any_element()
    }

    fn composer_in(&self, palette: presentation::ShellPalette, focused: bool, inline: bool) -> Div {
        let state = &self.state;
        let revision = state.connection.revision();
        let radius = presentation::tokens::RADIUS_COMPOSER;
        let compact = self.viewport.get().0 <= 590.;
        let mut composer = column()
            .scene_probe("composer-dock")
            .relative()
            .flex_none()
            .w_full()
            .px(px(if compact { 8. } else { 16. }))
            .py(px(if inline || compact {
                presentation::tokens::TIGHT
            } else {
                6.
            }))
            .gap(px(presentation::tokens::TIGHT))
            .rounded(px(radius))
            .bg(rgb(palette.sheet))
            .occlude()
            .border_1()
            .border_color(rgb(if focused {
                palette.focus
            } else {
                palette.divider
            }))
            .shadow(if focused {
                shell::glow(palette)
            } else {
                shell::paper_shadow(palette)
            });
        if let Some(report) = &state.editor_context
            && crate::editor_context::Owner::current(state, self.draft.directory.as_deref())
                .as_ref()
                == Some(&report.owner)
        {
            if let Some(path) = report.file() {
                let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
                let disposition = if report.excluded() {
                    "excluded"
                } else if report.sent() {
                    "sent"
                } else {
                    "included"
                };
                let mut chip = div()
                    .flex()
                    .flex_wrap()
                    .gap_1()
                    .child(format!("IDE · {} · {disposition}", view::safe_text(name)));
                if !self.draft.locked() && !self.composer.is_composing() {
                    chip = chip.child(
                        self.button(
                            "composer-editor-context",
                            if report.excluded() {
                                "Include IDE selection"
                            } else {
                                "Exclude IDE selection"
                            },
                            None,
                            Action::ToggleEditor(report.owner.clone()),
                        )
                        .track_focus(&self.editor_context_focus),
                    );
                }
                composer = composer.child(chip);
            }
            if report.status == "IDE context could not be read. The draft remains available." {
                composer = composer.child(report.status);
            }
        }
        composer = composer.children(crate::gpui_view::intelligent::answer_tray(
            &self.transcript_ui,
            state,
            palette,
        ));
        let stopping = self.draft.action(state) == ComposerAction::Stop;
        let input = if self.mirror_inputs() {
            div()
                .truncate()
                .px_2()
                .line_height(px(gpui_input::COMPOSER_HEIGHT))
                .text_color(rgb(if self.draft.text().is_empty() {
                    palette.tertiary_ink
                } else {
                    palette.ink
                }))
                .child(if self.draft.text().is_empty() {
                    composer_placeholder(stopping).into()
                } else {
                    view::safe_text(self.draft.text())
                })
                .into_any_element()
        } else {
            self.composer.view().into_any_element()
        };
        let directory_invalid = self.draft.directory.as_ref().is_some_and(|path| {
            state.chat.session.is_none()
                && view::visible(&state.chat.directories, revision)
                    .is_some_and(|dirs| !dirs.iter().any(|dir| &dir.path == path))
        });
        let send = if self.has_tool_command() {
            let enabled = self.opening_session.is_none() && !self.inline_child_answer_open();
            if enabled {
                self.button("compose", "enter open", None, Action::Compose)
                    .aria_label("Open Session tool")
                    .text_color(rgb(palette.on_accent))
                    .bg(rgb(palette.accent_solid))
                    .hover(move |style| style.shadow(shell::glow(palette)))
            } else {
                gpui_view::disabled_button(
                    "compose".into(),
                    "enter open",
                    "Open Session tool".into(),
                )
                .text_color(rgb(palette.tertiary_ink))
            }
            .flex_none()
            .h(px(28.))
            .px_2()
            .py_0()
            .flex()
            .items_center()
            .rounded(px(6.))
            .font_family(crate::fonts::MONO_FAMILY)
            .text_size(px(12.))
            .focus_visible(move |style| style.shadow(shell::glow(palette)))
        } else {
            let (action, enabled) = match self.draft.action(state) {
                ComposerAction::Send => (
                    gpui_view::ComposerButton::Send,
                    !self.draft.text().trim().is_empty() && !directory_invalid,
                ),
                ComposerAction::Stop => (gpui_view::ComposerButton::Stop, true),
            };
            let sender = self.sender.clone();
            gpui_view::composer_button(
                "compose",
                action,
                enabled && !self.inline_child_answer_open(),
                palette,
                Rc::new(move || {
                    let _ = sender.try_send(Action::Compose);
                }),
            )
        };
        let stop = self.draft.action(state) == ComposerAction::Stop && !self.has_tool_command();
        let crossfade = self.send_glide.toward(if stop { 1. } else { 0. });
        let outgoing = crossfade.moving().then(|| {
            let (glyph, ink, fill) = if stop {
                (
                    icons::Icon::ArrowUp,
                    palette.on_accent,
                    palette.accent_solid,
                )
            } else {
                (icons::Icon::Stop, palette.danger_ink, palette.sheet)
            };
            crossfade.apply(
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(presentation::tokens::RADIUS_CONTROL))
                    .bg(rgb(fill))
                    .child(icons::icon(glyph, presentation::tokens::ICON_ROW, ink)),
                "compose-outgoing",
                motion::QUICK,
                move |ghost, weight| ghost.opacity(if stop { 1. - weight } else { weight }),
            )
        });
        let send = div()
            .relative()
            .flex_none()
            .children(outgoing)
            .child(crossfade.apply(
                send,
                "compose-incoming",
                motion::QUICK,
                move |button, weight| button.opacity(if stop { weight } else { 1. - weight }),
            ))
            .into_any_element();
        let editor = div()
            .scene_probe("composer-input")
            .min_w_0()
            .h(px(gpui_input::COMPOSER_HEIGHT))
            .child(input);
        let model = self
            .footer_facts()
            .model
            .unwrap_or_else(|| "Model".to_owned());
        let model_tx = self.sender.clone();
        let model_button = gpui_view::action_button_with_body(
            "composer-model-menu".into(),
            div()
                .flex()
                .items_center()
                .gap(px(4.))
                .min_w_0()
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(px(if compact { 13. } else { 13.5 }))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(rgb(palette.secondary_ink))
                        .child(model),
                )
                .child(chevron_down(palette.tertiary_ink)),
            "Choose model".into(),
            None,
            Rc::new(move || {
                let _ = model_tx.try_send(Action::ComposerMenu(35));
            }),
        )
        .flex()
        .items_center()
        .h(px(26.))
        .px_2()
        .py_0()
        .max_w(px(if compact { 86. } else { 200. }))
        .rounded(px(presentation::tokens::RADIUS_CONTROL))
        .hover(move |style| shell::raise(style, palette))
        .focus_visible(move |style| style.shadow(shell::glow(palette)));
        let (above, middle) = if inline {
            (None, editor.flex_1().mx_2())
        } else {
            (Some(editor.w_full()), div().flex_1().min_w_0())
        };
        let tools = div()
            .scene_probe("composer-tools")
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(if compact { 2. } else { 4. }))
            .w_full()
            .child(self.icon_chip(
                "composer-attach",
                "Add to conversation",
                icons::Icon::Plus,
                palette,
                Action::ComposerMenu(34),
            ))
            .child(model_button)
            .child(self.icon_chip(
                "composer-sessions",
                "Open sessions",
                icons::Icon::Sessions,
                palette,
                Action::ComposerDestination(4),
            ))
            .child(middle)
            .child(self.more_tools(palette, compact))
            .child(self.icon_chip(
                "composer-meeting",
                "Meeting or Live Control",
                icons::Icon::Lines,
                palette,
                Action::ComposerMenu(37),
            ))
            .child(self.icon_chip(
                "composer-commands",
                "Voice commands",
                icons::Icon::Chat,
                palette,
                Action::ComposerMenu(36),
            ))
            .children(self.voice_entry(palette))
            .child(send);
        composer
            .relative()
            .children(self.voice_strip(palette))
            .children(above)
            .child(tools)
            .children(self.composer_menu.filter(|id| *id != 38).map(|id| {
                let menu = self
                    .shortcut_menu(id, palette)
                    .absolute()
                    .bottom(gpui::relative(1.))
                    .mb_2()
                    .when(matches!(id, 34 | 35), |menu| menu.left_0())
                    .when(!matches!(id, 34 | 35), |menu| menu.right_0())
                    .max_h(px((self.viewport.get().1 - 240.).max(90.)));
                gpui::deferred(menu).with_priority(1)
            }))
    }

    fn more_tools(&self, palette: presentation::ShellPalette, compact: bool) -> Div {
        let sender = self.sender.clone();
        let open = self.composer_menu == Some(38);
        let trigger = gpui_view::action_button_with_body(
            "composer-more".into(),
            shell::header_glyph(shell::HeaderGlyph::Ellipsis, 17., palette.secondary_ink),
            "More workspace tools".into(),
            None,
            Rc::new(move || {
                let _ = sender.try_send(Action::ComposerMenu(38));
            }),
        )
        .aria_expanded(open)
        .flex()
        .items_center()
        .justify_center()
        .size(px(if compact { 26. } else { 36. }))
        .p_0()
        .rounded(px(6.))
        .hover(move |style| shell::raise(style, palette))
        .focus_visible(move |style| style.shadow(shell::glow(palette)));
        div()
            .relative()
            .flex_none()
            .child(trigger)
            .when(open, |host| {
                let menu = self.shortcut_menu(38, palette);
                let overlay = gpui::canvas(
                    move |button, window, cx| {
                        let width = px(popup_width(38, window.viewport_size().width.into()));
                        let bottom = button.top() - px(7.);
                        let mut menu = menu
                            .w(width)
                            .max_h((bottom - px(8.)).max(px(0.)))
                            .into_any_element();
                        let measured = menu.layout_as_root(
                            size(width.into(), gpui::AvailableSpace::MaxContent),
                            window,
                            cx,
                        );
                        let x = (button.center().x - measured.width / 2.).clamp(
                            px(9.),
                            window.viewport_size().width - measured.width - px(9.),
                        );
                        menu.prepaint_at(gpui::point(x, bottom - measured.height), window, cx);
                        menu
                    },
                    |_, mut menu, window, cx| menu.paint(window, cx),
                )
                .absolute()
                .inset_0();
                host.child(gpui::deferred(overlay).with_priority(1))
            })
    }

    pub(super) fn open_composer_screen(
        &mut self,
        id: usize,
        window: &mut Window,
        cx: &mut Context<Root>,
    ) {
        let previous = self.composer_menu;
        self.composer_menu = match id {
            34..=38 | 44 if self.composer_menu != Some(id) => Some(id),
            _ => None,
        };
        if matches!(self.composer_menu, Some(36..=38)) {
            window.focus(&self.composer_menu_focus, cx);
        } else if self.composer_menu.is_none() && matches!(previous, Some(36..=38)) {
            window.focus(&self.composer.focus_handle(cx), cx);
        }
        if id == PICK_FILES && !self.dialog && !self.draft.locked() {
            let revision = self.state.connection.revision();
            let source = self.model_source();
            let response = cx.prompt_for_paths(PathPromptOptions {
                files: true,
                directories: false,
                multiple: true,
                prompt: Some("Attach files".into()),
            });
            self.dialog = true;
            cx.spawn_in(window, async move |root, cx| {
                let result = response.await;
                let _ =
                    root.update_in(cx, |root, window, cx| {
                        let Some(host) = &mut root.0 else { return };
                        host.dialog = false;
                        host.refresh(window, cx);
                        if revision != host.state.connection.revision()
                            || source != host.model_source()
                            || host.draft.locked()
                        {
                            host.notice = Some(
                            "The draft changed. Choose files again in the intended conversation."
                                .into(),
                        );
                        } else {
                            match result {
                                Ok(Ok(Some(paths))) => host.handle(
                                    Action::Input(InputEvent::FilesDropped(paths)),
                                    window,
                                    cx,
                                ),
                                Ok(Ok(None)) => (),
                                _ => host.notice = Some(
                                    "The file picker could not open. Try again or drop files here."
                                        .into(),
                                ),
                            }
                            window.focus(&host.composer.focus_handle(cx), cx);
                        }
                        host.update_inputs();
                        cx.notify();
                    });
            })
            .detach();
        }
        cx.notify();
    }

    fn model_provider_menu(
        &self,
        menu: gpui::Stateful<Div>,
        palette: presentation::ShellPalette,
    ) -> gpui::Stateful<Div> {
        let revision = self.state.connection.revision();
        let source = self.model_source();
        let catalog =
            view::visible(&self.state.models, revision).filter(|catalog| catalog.source == source);
        let new_chat = matches!(source, ui::ModelSource::Directory(_));
        let auto = if new_chat {
            self.staged_model_choice().is_none()
        } else {
            catalog.is_some_and(|catalog| catalog.current.is_none())
        };
        let providers = model_menu_providers(
            catalog
                .into_iter()
                .flat_map(|catalog| &catalog.items)
                .map(|item| item.identity.provider_id.as_str()),
        )
        .into_iter()
        .map(|provider| {
            let name = view::safe_text(management::provider_display_name(
                provider,
                view::visible(&self.state.system, revision),
            ));
            (provider.to_owned(), name)
        })
        .collect();
        let (rows, custom) = model_menu_rows(&self.sender, auto, new_chat, providers, palette);
        menu.children(rows)
            .child(popup_divider(palette))
            .child(custom)
    }

    fn popup_item(
        &self,
        id: impl Into<String>,
        icon: icons::Icon,
        label: impl Into<String>,
        chosen: Option<bool>,
        action: Action,
        palette: presentation::ShellPalette,
    ) -> gpui::Stateful<Div> {
        popup_row(
            self.sender.clone(),
            id.into(),
            icon,
            label.into(),
            chosen,
            action,
            palette,
        )
    }

    fn shortcut_menu(&self, id: usize, palette: presentation::ShellPalette) -> gpui::Stateful<Div> {
        let live = self
            .state
            .meeting
            .room
            .as_ref()
            .is_some_and(crate::meeting::Room::active);
        let destinations = popup_menu_items(id, live);
        let mut menu = column()
            .gap_0()
            .scene_probe("composer-menu")
            .id("composer-shortcuts")
            .occlude()
            .w(px(popup_width(id, self.viewport.get().0)))
            .overflow_y_scroll()
            .bg(if palette.daylight() {
                rgb(palette.sheet).into()
            } else {
                shell::alpha(palette.sheet, 0.98)
            })
            .border_1()
            .border_color(rgb(palette.field_edge))
            .rounded(px(15.))
            .p(px(6.))
            .shadow(shell::lifted(palette))
            .text_color(rgb(palette.ink));
        if id == 34 {
            menu = menu.child(attach_row(self.sender.clone(), palette));
        }
        if id == 35 {
            menu = self.model_provider_menu(menu, palette);
        }
        if id == 36 {
            let prefs = &self.voice.prefs;
            let label = if prefs.source.cloud().is_none() {
                "On this Mac".to_owned()
            } else if let Some(route) = self.voice_route() {
                format!(
                    "{} · {}",
                    route.cloud.label(),
                    prefs.server_prefs(route.cloud).chat_voice()
                )
            } else {
                "Choose a voice account".to_owned()
            };
            menu = menu.child(popup_note(
                format!("{label} / {}", prefs.persona.label()),
                palette,
            ));
        }
        if id == 44 {
            let failed = self.catalog_failed();
            let connected = self.state.connection.revision().is_some();
            menu = menu.child(popup_note(
                composer_menu_note_44(failed, connected).into(),
                palette,
            ));
            menu = if failed {
                menu.child(self.popup_item(
                    "catalog-retry",
                    icons::Icon::Refresh,
                    "Retry models",
                    None,
                    Action::RetryComposer,
                    palette,
                ))
            } else {
                menu.child(self.popup_item(
                    "catalog-open",
                    icons::Icon::Sliders,
                    "Choose model",
                    None,
                    Action::Pane(Pane::Models),
                    palette,
                ))
            };
        }
        let visible = MoreState {
            page: self.state.page,
            sessions_open: self.reading.left,
            inspector_open: self.inspector_open(),
            tab: self.visible_companion_tab(),
            files: self.files_panel.active,
            review: self.files_panel.review,
            usage: self.companion.usage_dock.is_some(),
            quick: self.quick_panel,
        };
        for (index, item) in destinations.into_iter().enumerate() {
            if item.divider_before {
                menu = menu.child(popup_divider(palette));
            }
            let chosen = (id == 38).then(|| visible.active(item.screen));
            let live = id == 37 && item.screen == 31;
            let row = self
                .popup_item(
                    format!("composer-destination-{}", item.screen),
                    item.icon,
                    item.label,
                    chosen,
                    destination_action(id, item.screen),
                    palette,
                )
                .when(matches!(id, 36..=38) && index == 0, |row| {
                    row.track_focus(&self.composer_menu_focus)
                })
                .capture_key_down(|event, _, cx| {
                    if event.is_held && matches!(event.keystroke.key.as_str(), "enter" | "space") {
                        cx.stop_propagation();
                    }
                });
            menu = menu.child(match self.live_entry_hint().filter(|_| live) {
                Some(hint) => row
                    .scene_probe("live-control-entry")
                    .tooltip(icons::hint(&hint, palette)),
                None => row,
            });
        }
        menu
    }
}

pub(super) fn composer_frame(input: impl IntoElement, edge: u32) -> Div {
    div()
        .scene_probe("composer-input")
        .debug_selector(|| "composer input".into())
        .h(px(26.))
        .flex_none()
        .border_1()
        .border_color(rgb(edge))
        .child(input)
}

#[cfg(test)]
mod tests {
    use super::{
        Action, PICK_FILES, attach_row, destination_action, live_control, model_menu_rows,
        popup_row, presentation,
    };
    use super::{
        CATALOG_OFFLINE_NOTE, MoreState, composer_menu_note_44, composer_placeholder,
        popup_menu_items, popup_width,
    };
    use crate::{companion::Tab, files::Screen, gpui_host::icons::Icon, ui::Page};
    use async_channel::Sender;
    use gpui::{Context, IntoElement, Render, Window, prelude::*, px};

    #[test]
    fn composer_placeholder_switches_between_idle_and_stopping() {
        assert_eq!(composer_placeholder(false), "Message YCoding…");
        assert_eq!(composer_placeholder(true), "Steer or add a message…");
    }

    #[test]
    fn the_model_menu_lists_each_provider_once_in_catalog_order() {
        assert_eq!(
            super::model_menu_providers(["openai", "google", "openai", "local"].into_iter()),
            vec!["openai", "google", "local"]
        );
    }

    #[test]
    fn popup_width_clamps_to_narrow_viewports_and_widens_voice_menu() {
        assert_eq!(popup_width(34, 1363.), 207.);
        assert_eq!(popup_width(36, 1363.), 248.);
        assert_eq!(popup_width(36, 240.), 222.);
        assert_eq!(popup_width(38, 150.), 132.);
    }

    #[test]
    fn popup_menus_carry_icons_labels_and_voice_divider() {
        let add = popup_menu_items(34, false);
        assert_eq!(
            add.iter()
                .map(|it| (it.screen, it.label, it.icon))
                .collect::<Vec<_>>(),
            vec![
                (20, "Artifacts", Icon::Copy),
                (19, "Rollout scenarios", Icon::Chart),
                (18, "Open 3D example", Icon::Cube),
                (7, "Projects", Icon::Folder),
            ]
        );
        let voice = popup_menu_items(36, true);
        assert_eq!(voice[2].screen, 26);
        assert!(voice[3].divider_before);
        assert_eq!(voice[3].icon, Icon::Lines);
        assert_eq!(voice.len(), 4);
        assert_eq!(voice[0].label, "Show a 3D example");
        let more = popup_menu_items(38, false);
        assert_eq!(more.len(), 10);
        assert_eq!(more[0].icon, Icon::Chat);
        assert_eq!(more[2].icon, Icon::Activity);
        assert_eq!(more[3].icon, Icon::Terminal);
        assert_eq!(more[6].icon, Icon::PieChart);
        assert_eq!(more[7].icon, Icon::Chart);
        assert_eq!(more[9].icon, Icon::Copy);
    }

    #[test]
    fn more_menu_marks_pages_drawer_artifacts_and_inspector_tabs_distinctly() {
        assert!(
            MoreState {
                page: Page::Sessions,
                sessions_open: false,
                inspector_open: false,
                tab: Tab::Context,
                files: None,
                usage: false,
                review: false,
                quick: None
            }
            .active(4)
        );
        assert!(
            MoreState {
                page: Page::Chat,
                sessions_open: true,
                inspector_open: false,
                tab: Tab::Context,
                files: None,
                usage: false,
                review: false,
                quick: None
            }
            .active(4)
        );
        assert!(
            !MoreState {
                page: Page::Chat,
                sessions_open: false,
                inspector_open: false,
                tab: Tab::Context,
                files: None,
                usage: false,
                review: false,
                quick: None
            }
            .active(4)
        );
        assert!(
            MoreState {
                page: Page::Projects,
                sessions_open: false,
                inspector_open: false,
                tab: Tab::Context,
                files: None,
                usage: false,
                review: false,
                quick: None
            }
            .active(7)
        );
        assert!(
            !MoreState {
                page: Page::Usage,
                sessions_open: false,
                inspector_open: false,
                tab: Tab::Context,
                files: None,
                usage: false,
                review: false,
                quick: None
            }
            .active(16)
        );
        assert!(
            MoreState {
                page: Page::Chat,
                sessions_open: false,
                inspector_open: true,
                tab: Tab::Context,
                files: None,
                usage: true,
                review: false,
                quick: None
            }
            .active(16)
        );
        assert!(
            !MoreState {
                page: Page::Chat,
                sessions_open: false,
                inspector_open: true,
                tab: Tab::Context,
                files: None,
                usage: true,
                review: false,
                quick: None
            }
            .active(14)
        );
        assert!(
            MoreState {
                page: Page::Settings,
                sessions_open: false,
                inspector_open: false,
                tab: Tab::Context,
                files: None,
                usage: false,
                review: false,
                quick: None
            }
            .active(6)
        );
        assert!(
            MoreState {
                page: Page::Chat,
                sessions_open: false,
                inspector_open: true,
                tab: Tab::Changes,
                files: None,
                usage: false,
                review: false,
                quick: None
            }
            .active(21)
        );
        assert!(
            !MoreState {
                page: Page::Chat,
                sessions_open: false,
                inspector_open: true,
                tab: Tab::Changes,
                files: Some(Screen::ArtifactViewer),
                usage: false,
                review: false,
                quick: None
            }
            .active(21)
        );
        assert!(
            MoreState {
                page: Page::Chat,
                sessions_open: false,
                inspector_open: true,
                tab: Tab::Changes,
                files: Some(Screen::ArtifactViewer),
                usage: false,
                review: false,
                quick: None
            }
            .active(20)
        );
    }

    #[test]
    fn revamp_more_menu_does_not_check_review_for_pending_approvals() {
        assert!(
            !MoreState {
                page: Page::Chat,
                sessions_open: false,
                inspector_open: true,
                tab: Tab::Review,
                files: None,
                usage: false,
                review: false,
                quick: None
            }
            .active(22)
        );
    }

    #[test]
    fn revamp_more_menu_checks_visible_docks_instead_of_covered_content() {
        use super::shell::quick_panel::Kind;
        let file = MoreState {
            page: Page::Chat,
            sessions_open: false,
            inspector_open: true,
            tab: Tab::Changes,
            files: Some(Screen::CompareRevisions),
            review: true,
            usage: false,
            quick: None,
        };
        let checked = |state: MoreState| {
            popup_menu_items(38, false)
                .into_iter()
                .filter(|item| state.active(item.screen))
                .map(|item| item.screen)
                .collect::<Vec<_>>()
        };
        assert_eq!(checked(file), [22]);
        assert!(
            checked(MoreState {
                review: false,
                ..file
            })
            .is_empty()
        );
        assert_eq!(
            checked(MoreState {
                quick: Some(Kind::Sessions),
                ..file
            }),
            [4]
        );
        assert_eq!(
            checked(MoreState {
                quick: Some(Kind::Settings),
                ..file
            }),
            [6]
        );
        assert_eq!(
            checked(MoreState {
                usage: true,
                ..file
            }),
            [16]
        );
        assert_eq!(
            checked(MoreState {
                tab: Tab::Running,
                ..file
            }),
            [13]
        );
        assert_eq!(
            checked(MoreState {
                tab: Tab::Activity,
                ..file
            }),
            [5]
        );
        assert!(
            checked(MoreState {
                inspector_open: false,
                ..file
            })
            .is_empty()
        );
    }

    #[test]
    fn catalog_menu_note_reflects_failure_and_connection_state() {
        assert_eq!(composer_menu_note_44(true, true), CATALOG_OFFLINE_NOTE);
        assert_eq!(composer_menu_note_44(false, true), "Workspace connected");
        assert_eq!(
            composer_menu_note_44(false, false),
            "Waiting for workspace connection"
        );
    }

    struct Rows {
        sender: Sender<Action>,
        menu: usize,
    }

    impl Render for Rows {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let palette = presentation::shell_palette("light", false);
            let mut rows = super::column().w(px(240.));
            if self.menu == 35 {
                let (providers, custom) = model_menu_rows(
                    &self.sender,
                    true,
                    false,
                    vec![("openai".into(), "OpenAI".into())],
                    palette,
                );
                return rows.children(providers).child(custom);
            }
            if self.menu == 34 {
                rows = rows.child(attach_row(self.sender.clone(), palette));
            }
            rows.children(popup_menu_items(self.menu, false).into_iter().map(|item| {
                popup_row(
                    self.sender.clone(),
                    format!("composer-destination-{}", item.screen),
                    item.icon,
                    item.label.into(),
                    None,
                    destination_action(self.menu, item.screen),
                    palette,
                )
            }))
        }
    }

    fn clicked(cx: &mut gpui::TestAppContext, menu: usize, ids: &[&'static str]) -> Vec<Action> {
        let (sender, receiver) = async_channel::unbounded();
        let (_, cx) = cx.add_window_view(move |_, _| Rows { sender, menu });
        for id in ids {
            let row = cx.debug_bounds(id).unwrap();
            cx.simulate_click(row.center(), Default::default());
        }
        std::iter::from_fn(|| receiver.try_recv().ok()).collect()
    }

    #[gpui::test]
    fn each_plus_menu_entry_starts_its_own_action(cx: &mut gpui::TestAppContext) {
        let actions = clicked(
            cx,
            34,
            &[
                "choose-files",
                "composer-destination-20",
                "composer-destination-19",
                "composer-destination-18",
                "composer-destination-7",
            ],
        );
        assert!(matches!(
            actions.as_slice(),
            [
                Action::ComposerMenu(PICK_FILES),
                Action::ComposerDestination(20),
                Action::ComposerDestination(19),
                Action::ComposerDestination(18),
                Action::ComposerDestination(7),
            ]
        ));
    }

    #[gpui::test]
    fn each_model_menu_entry_starts_its_own_action(cx: &mut gpui::TestAppContext) {
        let actions = clicked(
            cx,
            35,
            &[
                "model-menu-auto",
                "model-menu-provider-openai",
                "model-menu-custom",
            ],
        );
        assert!(matches!(
            actions.as_slice(),
            [
                Action::AutoModel,
                Action::ProviderModels(provider),
                Action::CustomModel(false),
            ] if provider == "openai"
        ));
    }

    #[gpui::test]
    fn the_shortcut_menu_live_control_row_toggles_live_control(cx: &mut gpui::TestAppContext) {
        let actions = clicked(cx, 37, &["composer-destination-31"]);
        assert!(matches!(
            actions.as_slice(),
            [Action::Live(live_control::Action::Toggle)]
        ));
    }
}
