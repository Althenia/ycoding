use super::*;

const COLUMN_GAP: f32 = 58.;
const PAGE_ROW: f32 = 73.;
const PAGE_ROWS: f32 = 5.;

struct MenuItem {
    id: String,
    title: String,
    checked: bool,
    action: Action,
}

pub(super) fn preview_wave(
    lab: &Lab,
    bars: &[f32],
    palette: presentation::ShellPalette,
) -> gpui::Stateful<Div> {
    let progress = lab.playback_progress().2;
    let played = lab.played_bars();
    div()
        .id("voice-lab-bars")
        .scene_probe("voice-lab-bars")
        .debug_selector(|| "voice-lab-bars".into())
        .relative()
        .h(px(80.))
        .flex()
        .items_center()
        .gap(px(2.))
        .overflow_hidden()
        .children((0..model::BARS).map(|index| {
            let level = bars.get(index).copied().unwrap_or(0.);
            div()
                .flex_1()
                .min_w_0()
                .rounded(px(2.))
                .h(px(4. + level * 72.))
                .bg(rgb(if index < played {
                    palette.accent_graphic
                } else {
                    palette.field_edge
                }))
        }))
        .child(
            div()
                .scene_probe("voice-lab-playhead")
                .debug_selector(|| "voice-lab-playhead".into())
                .absolute()
                .top_0()
                .bottom_0()
                .left(gpui::relative(progress))
                .w(px(2.))
                .bg(rgb(palette.accent_graphic)),
        )
}

impl Desktop {
    pub(super) fn lab_button(
        &self,
        id: &str,
        body: impl IntoElement,
        label: String,
        pressed: Option<bool>,
        action: Action,
    ) -> gpui::Stateful<Div> {
        let sender = self.sender.clone();
        let action = HostAction::Voice(voice::Action::Lab(action));
        gpui_view::action_button_with_body(
            id.into(),
            body,
            label,
            pressed,
            Rc::new(move || {
                let _ = sender.try_send(action.clone());
            }),
        )
    }

    fn lab_menu(
        &self,
        host: &LabHost,
        id: &str,
        (label, body): (String, Div),
        kind: Menu,
        items: Vec<MenuItem>,
        palette: presentation::ShellPalette,
    ) -> Div {
        let open = host.menu == Some(kind);
        let trigger = self
            .lab_button(id, body, label.clone(), None, Action::Menu(Some(kind)))
            .aria_expanded(open)
            .h(px(34.))
            .px(px(10.))
            .flex()
            .items_center()
            .rounded(px(8.))
            .bg(gpui::transparent_black())
            .shadow(Vec::new())
            .text_size(px(14.))
            .text_color(rgb(palette.ink));
        let menu = open.then(|| {
            let mut menu = div()
                .id(gpui::SharedString::from(format!("{id}-menu")))
                .scene_probe(&format!("{id}-menu"))
                .role(Role::Menu)
                .aria_label(label)
                .absolute()
                .top(px(38.))
                .right_0()
                .min_w(px(220.))
                .max_h(px(320.))
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .gap(px(2.))
                .p(px(4.))
                .rounded(px(10.))
                .border_1()
                .border_color(rgb(palette.divider))
                .bg(rgb(palette.sheet))
                .occlude();
            for item in items {
                menu = menu.child(
                    self.lab_button(
                        &item.id,
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(12.))
                            .w_full()
                            .child(item.title.clone())
                            .when(item.checked, |row| {
                                row.child(icons::icon(
                                    icons::Icon::Check,
                                    14.,
                                    palette.accent_graphic,
                                ))
                            }),
                        item.title,
                        Some(item.checked),
                        item.action,
                    )
                    .role(Role::MenuItem)
                    .h(px(30.))
                    .px(px(8.))
                    .flex()
                    .items_center()
                    .rounded(px(6.))
                    .bg(gpui::transparent_black())
                    .shadow(Vec::new())
                    .text_size(px(13.))
                    .text_color(rgb(palette.ink)),
                );
            }
            gpui::deferred(menu).with_priority(1)
        });
        div().relative().flex_none().child(trigger).children(menu)
    }

    pub(super) fn voice_page(
        &self,
        host: &LabHost,
        palette: presentation::ShellPalette,
        window: &Window,
    ) -> AnyElement {
        let lab = &host.lab;
        let width = f32::from(window.viewport_size().width);
        let caps = self.voice_capabilities();
        let offered = Source::offered(caps);
        let route = caps.and_then(|caps| lab.draft.resolve_route(caps));
        let issue = if route.is_none() && self.voice_ready() {
            "Choose an available account in Voice & audio.".to_owned()
        } else {
            self.voice_setup_issue().to_owned()
        };
        let blocked = cloud_source_issue(
            lab.draft.source,
            route.is_some(),
            route.as_ref().map(|route| route.cloud),
            &issue,
        );
        let voice_name = |source: Source, id: Option<&str>| match source {
            Source::Device => id
                .and_then(|id| host.devices.iter().find(|voice| voice.id == id))
                .map_or_else(|| "No voice".to_owned(), |voice| voice.name.clone()),
            Source::GeminiLive | Source::OpenaiRealtime => id.unwrap_or("No voice").to_owned(),
        };
        let chosen = voice_name(lab.draft.source, lab.draft.voice());
        let saved = voice_name(lab.saved.source, lab.saved.voice());
        let soft = rgb(palette.secondary_ink);
        let muted = |text: &str| {
            div()
                .flex_none()
                .text_size(px(14.))
                .text_color(rgb(palette.tertiary_ink))
                .child(text.to_owned())
        };

        let mut more = vec![
            MenuItem {
                id: "voice-lab-more-save".into(),
                title: "Save & try".into(),
                checked: false,
                action: Action::Save,
            },
            MenuItem {
                id: "voice-lab-reset".into(),
                title: "Reset defaults".into(),
                checked: false,
                action: Action::Reset,
            },
        ];
        if lab.draft.source != Source::Device && offered.contains(&Source::Device) {
            more.push(MenuItem {
                id: "voice-lab-source-device".into(),
                title: "Use voices on this Mac".into(),
                checked: false,
                action: Action::Source(Source::Device),
            });
        }
        if lab.draft.speed_supported() {
            let speed = lab.draft.speed.label();
            more.push(MenuItem {
                id: "voice-lab-slower".into(),
                title: format!("Speak slower ({speed})"),
                checked: false,
                action: Action::Speed(-1),
            });
            more.push(MenuItem {
                id: "voice-lab-faster".into(),
                title: format!("Speak faster ({speed})"),
                checked: false,
                action: Action::Speed(1),
            });
        }
        if let Some(cloud) = lab.draft.source.cloud()
            && route.is_some()
        {
            more.push(MenuItem {
                id: "voice-lab-live-cloud".into(),
                title: format!("Speak Live control summaries with {}", cloud.label()),
                checked: lab.draft.live_cloud,
                action: Action::LiveCloud(!lab.draft.live_cloud),
            });
        }
        if lab.draft.cue != Cue::Off {
            for kind in CueKind::ALL {
                more.push(MenuItem {
                    id: format!("voice-lab-try-{}", kind.label().to_lowercase()),
                    title: format!("Play {} cue", kind.label()),
                    checked: false,
                    action: Action::Try(kind),
                });
            }
        }

        let header = div()
            .scene_probe("voice-lab-header")
            .flex()
            .flex_none()
            .items_center()
            .gap_3()
            .px_4()
            .h(px(presentation::tokens::SHELL_HEADER))
            .bg(rgb(palette.chrome))
            .border_b_1()
            .border_color(rgb(palette.divider))
            .child(shell::wordmark_for(palette, width))
            .child(muted("/"))
            .child(div().text_size(px(14.)).text_color(soft).child("Settings"))
            .child(muted("›"))
            .child(
                div()
                    .text_size(px(14.))
                    .font_weight(FontWeight::MEDIUM)
                    .child("Voice & audio"),
            )
            .child(div().flex_1())
            .child(
                self.lab_button(
                    "voice-lab-close",
                    div().child("← Workspace"),
                    "Workspace, close without saving".into(),
                    None,
                    Action::Cancel,
                )
                .h(px(34.))
                .px(px(10.))
                .flex()
                .items_center()
                .rounded(px(8.))
                .bg(gpui::transparent_black())
                .shadow(Vec::new())
                .text_size(px(14.))
                .text_color(soft),
            )
            .child(self.lab_menu(
                host,
                "voice-lab-more",
                ("More voice options".into(), div().child("···")),
                Menu::More,
                more,
                palette,
            ));

        let title = div()
            .flex()
            .items_start()
            .justify_between()
            .gap_4()
            .pb(px(30.))
            .border_b_1()
            .border_color(rgb(palette.divider))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(12.))
                    .child(
                        div()
                            .id("voice-lab-title")
                            .role(Role::Heading)
                            .aria_label("Voice & audio")
                            .text_size(px(32.))
                            .line_height(px(38.))
                            .font_weight(FontWeight::BOLD)
                            .child("Voice & audio"),
                    )
                    .child(
                        div()
                            .text_size(px(16.))
                            .text_color(soft)
                            .child("For voice chat and Live Control"),
                    ),
            )
            .child(
                div()
                    .id("voice-lab-selected")
                    .role(Role::Status)
                    .aria_label(format!("{saved} selected"))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .pt(px(8.))
                    .text_size(px(14.))
                    .text_color(rgb(palette.success_ink))
                    .child(icons::icon(icons::Icon::Check, 16., palette.success_ink))
                    .child(format!("{saved} selected")),
            );

        let mut sources = settings_pages::pref_segmented_group(
            "voice-lab-source",
            Role::Group,
            "Voice source",
            346.,
            palette,
        )
        .h(px(46.));
        for source in Source::ALL {
            let selected = lab.draft.source == source;
            if source == Source::Device && !selected {
                continue;
            }
            let id = format!("voice-lab-provider-{source:?}").to_lowercase();
            if offered.contains(&source) {
                sources = sources.child(
                    settings_pages::pref_segment_button(
                        self.lab_button(
                            &id,
                            div().child(source.label()),
                            source.label().into(),
                            Some(selected),
                            Action::Source(source),
                        ),
                        selected,
                        palette,
                    )
                    .h(px(38.)),
                );
            } else {
                sources = sources.child(
                    settings_pages::pref_segment_button(
                        gpui_view::disabled_button(
                            id,
                            source.label(),
                            format!("{}: {issue}", source.label()),
                        )
                        .aria_toggled(if selected {
                            gpui::Toggled::True
                        } else {
                            gpui::Toggled::False
                        }),
                        selected,
                        palette,
                    )
                    .h(px(38.))
                    .text_color(rgb(palette.tertiary_ink))
                    .tooltip(super::super::icons::hint(&issue, palette)),
                );
            }
        }

        let account = lab.draft.source.cloud().and_then(|cloud| {
            let routes = caps.and_then(|caps| caps.voice_routes.as_ref())?;
            let items: Vec<MenuItem> = routes
                .choices
                .iter()
                .filter(|row| row.provider == cloud.integration())
                .enumerate()
                .map(|(index, row)| MenuItem {
                    id: format!("voice-lab-profile-{index}"),
                    title: format!("{} · {}", row.label, row.model),
                    checked: route.as_ref().is_some_and(|route| route.matches(row)),
                    action: Action::Account(row.clone()),
                })
                .collect();
            let current = route
                .as_ref()
                .and_then(|route| route.label.clone())
                .unwrap_or_else(|| "Choose an account".to_owned());
            Some(
                self.lab_menu(
                    host,
                    "voice-lab-profile",
                    (
                        format!("Voice account, {current}"),
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(icons::icon(
                                icons::Icon::UsersRound,
                                15.,
                                palette.secondary_ink,
                            ))
                            .child(current)
                            .child(div().text_color(soft).child("\u{25be}")),
                    ),
                    Menu::Account,
                    items,
                    palette,
                ),
            )
        });

        let fixed_key = lab
            .draft
            .source
            .cloud()
            .filter(|_| account.is_none())
            .map(|_| {
                let profile = route
                    .as_ref()
                    .and_then(|route| route.label.as_deref())
                    .unwrap_or("Not set");
                div()
                    .id("voice-lab-profile")
                    .scene_probe("voice-lab-profile")
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(14.))
                    .text_color(soft)
                    .child(format!("API key · {profile}"))
            });

        let locale = self.lab_menu(
            host,
            "voice-lab-locale",
            (
                format!("Language, {}", lab.draft.locale.label()),
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(icons::icon(icons::Icon::Globe, 16., palette.secondary_ink))
                    .child(lab.draft.locale.label())
                    .child(div().text_color(soft).child("\u{25be}")),
            ),
            Menu::Locale,
            Locale::ALL
                .into_iter()
                .map(|locale| MenuItem {
                    id: format!("voice-lab-locale-{}", locale.tag()),
                    title: locale.label().into(),
                    checked: lab.draft.locale == locale,
                    action: Action::Locale(locale),
                })
                .collect(),
            palette,
        );

        let rows = host.voice_rows();
        let empty = rows.is_empty();
        host.reveal_selected();
        let mut list = div()
            .id("voice-lab-voices")
            .scene_probe("voice-lab-voices")
            .role(Role::List)
            .aria_label("Voices")
            .flex()
            .flex_col()
            .max_h(px(PAGE_ROWS * PAGE_ROW))
            .overflow_y_scroll()
            .track_scroll(&host.voices);
        for (index, (id, name, note)) in rows.into_iter().enumerate() {
            let selected = lab.draft.voice() == Some(id.as_str());
            let playing = lab.is_playing_voice(&id);
            let row_id = format!("voice-lab-voice-{index}");
            let (disc_label, disc_action) = if playing {
                (format!("Stop {name} preview"), Action::Preview)
            } else {
                (format!("Preview {name}"), Action::PreviewVoice(id.clone()))
            };
            let disc = self
                .lab_button(
                    &format!("{row_id}-preview"),
                    div().child(if playing { "■" } else { "▶" }),
                    disc_label,
                    Some(playing),
                    disc_action,
                )
                .size(px(40.))
                .p_0()
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded_full()
                .bg(rgb(if selected {
                    palette.selected
                } else {
                    palette.hover
                }))
                .shadow(Vec::new())
                .text_size(px(12.))
                .text_color(rgb(if selected {
                    palette.accent_graphic
                } else {
                    palette.ink
                }));
            let select = self
                .lab_button(
                    &row_id,
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(12.))
                        .w_full()
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .min_w_0()
                                .child(div().text_size(px(17.)).child(name.clone()))
                                .child(
                                    div()
                                        .text_size(px(13.))
                                        .text_color(soft)
                                        .child(note.clone()),
                                ),
                        )
                        .child(
                            div()
                                .flex_none()
                                .size(px(20.))
                                .rounded_full()
                                .border_1()
                                .border_color(rgb(palette.field_edge))
                                .flex()
                                .items_center()
                                .justify_center()
                                .when(selected, |dot| {
                                    dot.border_color(rgb(palette.accent_solid))
                                        .bg(rgb(palette.accent_solid))
                                        .child(icons::icon(
                                            icons::Icon::Check,
                                            12.,
                                            palette.on_accent,
                                        ))
                                }),
                        ),
                    format!("{name}, {note}{}", if selected { ", selected" } else { "" }),
                    Some(selected),
                    Action::Voice(id),
                )
                .flex_1()
                .min_w_0()
                .p_0()
                .bg(gpui::transparent_black())
                .shadow(Vec::new())
                .font_weight(FontWeight::NORMAL)
                .text_color(rgb(palette.ink));
            list = list.child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(18.))
                    .h(px(PAGE_ROW))
                    .px(px(15.))
                    .border_color(rgb(palette.divider))
                    .when_else(
                        selected,
                        |row| {
                            row.rounded(px(14.))
                                .border_1()
                                .bg(rgb(palette.current))
                                .border_color(rgb(palette.accent_line))
                        },
                        |row| row.border_b_1(),
                    )
                    .child(disc)
                    .child(select)
                    .scene_probe(&row_id),
            );
        }

        let playing = lab.playing().is_some();
        let current = lab.current();
        let (elapsed, total, _) = lab.playback_progress();
        let clock = |seconds: f64| {
            let whole = seconds.max(0.).floor() as u64;
            format!("{}:{:02}", whole / 60, whole % 60)
        };
        let bars = match (&lab.playback, &current) {
            (Playback::Playing { bars, .. }, _) => bars.clone(),
            (
                _,
                Some(Audition::Voice {
                    voice: Some(voice),
                    persona,
                    locale,
                    ..
                }),
            ) => host
                .heard(voice, *persona, *locale)
                .cloned()
                .unwrap_or_default(),
            _ => Vec::new(),
        };
        let wave = preview_wave(lab, &bars, palette);
        let primary = if playing {
            self.lab_button(
                "voice-lab-play",
                div().child("■ Stop"),
                "Stop preview".into(),
                Some(true),
                Action::Preview,
            )
        } else if lab.dirty() {
            self.lab_button(
                "voice-lab-save",
                div().child(format!("Use {chosen}")),
                format!("Use {chosen}: save and try"),
                None,
                Action::Save,
            )
            .bg(rgb(palette.accent_solid))
            .text_color(rgb(palette.on_accent))
        } else if let Some(reason) = blocked.as_deref() {
            gpui_view::disabled_button(
                "voice-lab-play".into(),
                "▶ Preview",
                format!("Play sample: {reason}"),
            )
            .tooltip(super::super::icons::hint(reason, palette))
        } else if current.is_some() {
            self.lab_button(
                "voice-lab-play",
                div().child("▶ Preview"),
                "Play sample".into(),
                Some(false),
                Action::Preview,
            )
        } else {
            gpui_view::disabled_button("voice-lab-play".into(), "▶ Preview", "Play sample".into())
        };
        let caption = match lab.playing().or(current.as_ref()) {
            Some(Audition::Voice { text, .. }) => format!("“{text}”"),
            Some(Audition::Cue(cue, _)) => format!(
                "{} cues play only when Live control confirms a change.",
                cue.label()
            ),
            None => "Interface sounds are off. Spoken replies stay on.".into(),
        };
        let (name, state) = self.hero_labels(host);
        let hero = div()
            .id("voice-lab-preview")
            .scene_probe("voice-lab-preview")
            .role(Role::Group)
            .aria_label(format!("Voice preview, {name}"))
            .flex()
            .flex_col()
            .gap(px(12.))
            .px(px(26.))
            .pt(px(18.))
            .pb(px(30.))
            .rounded(px(18.))
            .bg(rgb(palette.sheet))
            .border_1()
            .border_color(rgb(palette.divider))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.))
                    .child(
                        div()
                            .scene_probe("voice-lab-now")
                            .scene_probe(&format!("voice-lab-now={name}"))
                            .min_w_0()
                            .truncate()
                            .text_size(px(18.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(name),
                    )
                    .child(
                        primary
                            .flex_none()
                            .h(px(35.))
                            .px(px(16.))
                            .flex()
                            .items_center()
                            .rounded(px(9.))
                            .border_1()
                            .border_color(rgb(palette.divider)),
                    ),
            )
            .child(wave)
            .child(
                div()
                    .scene_probe("voice-lab-times")
                    .flex()
                    .justify_between()
                    .font_family(crate::fonts::MONO_FAMILY)
                    .text_size(px(13.))
                    .text_color(soft)
                    .child(
                        div()
                            .text_color(rgb(palette.accent_graphic))
                            .child(clock(elapsed)),
                    )
                    .child(clock(total)),
            )
            .child(
                div()
                    .id("voice-lab-state")
                    .scene_probe("voice-lab-state")
                    .role(Role::Status)
                    .aria_label(state.clone())
                    .flex()
                    .justify_center()
                    .pt(px(12.))
                    .text_size(px(16.))
                    .child(
                        div()
                            .scene_probe("voice-lab-caption")
                            .min_w_0()
                            .child(caption),
                    ),
            );

        let error = lab
            .error
            .as_ref()
            .filter(|_| host.screen != Some(VoiceScreen::VoiceBusy))
            .cloned()
            .map(|error| {
                div()
                    .id("voice-lab-error")
                    .scene_probe("voice-lab-error")
                    .role(Role::Alert)
                    .aria_label(error.clone())
                    .mt(px(12.))
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .text_size(px(13.))
                    .text_color(rgb(palette.danger_ink))
                    .child(div().flex_1().min_w_0().child(error))
                    .when(lab.has_retryable_audition(), |row| {
                        row.child(settings_pages::pref_option_button(
                            self.lab_button(
                                "voice-lab-retry",
                                div().child("Retry"),
                                "Retry preview".into(),
                                None,
                                Action::Retry,
                            ),
                            palette,
                        ))
                    })
            });
        let consent = host
            .disclosure
            .as_ref()
            .filter(|pending| {
                Some(pending.revision) == self.state.connection.revision()
                    && route.as_ref() == Some(&pending.route)
            })
            .map(|pending| {
                let cloud = pending.route.cloud;
                let company = match cloud {
                    Cloud::GeminiLive => "Google",
                    Cloud::OpenaiRealtime => "OpenAI",
                };
                let account = pending
                    .route
                    .label
                    .as_deref()
                    .map_or_else(String::new, |name| format!(" (API key profile “{name}”)"));
                div()
                    .scene_probe("voice-lab-disclosure")
                    .mt(px(12.))
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(13.))
                            .text_color(rgb(palette.warning_ink))
                            .child(format!("Hearing a {} voice sends only this sample line to {company} on your account{account} and may be billed. No Session content, screen or microphone is sent.", cloud.label())),
                    )
                    .child(settings_pages::pref_option_button(
                        self.lab_button(
                            "voice-lab-allow-cloud",
                            div().child("Allow cloud preview"),
                            format!("Allow {} preview", cloud.label()),
                            None,
                            Action::AllowCloud,
                        ),
                        palette,
                    ))
            });

        let choice_row = |label: &'static str| {
            div().flex().items_center().gap(px(16.)).child(
                div()
                    .w(px(96.))
                    .flex_none()
                    .text_size(px(16.))
                    .font_weight(FontWeight::MEDIUM)
                    .child(label),
            )
        };
        let mut personas = settings_pages::pref_segmented_group(
            "voice-lab-persona",
            Role::Group,
            "Persona",
            0.,
            palette,
        )
        .flex_1()
        .h(px(42.));
        for persona in Persona::ALL {
            let selected = lab.draft.persona == persona;
            personas = personas.child(
                settings_pages::pref_segment_button(
                    self.lab_button(
                        &format!("voice-lab-persona-{}", persona.label().to_lowercase()),
                        div().child(persona.label()),
                        persona.label().into(),
                        Some(selected),
                        Action::Persona(persona),
                    ),
                    selected,
                    palette,
                )
                .h(px(34.)),
            );
        }
        let mut cues = settings_pages::pref_segmented_group(
            "voice-lab-cues",
            Role::Group,
            "Sounds",
            0.,
            palette,
        )
        .flex_1()
        .h(px(42.));
        for cue in Cue::ALL {
            let selected = lab.draft.cue == cue;
            cues = cues.child(
                settings_pages::pref_segment_button(
                    self.lab_button(
                        &format!("voice-lab-cue-{}", cue.label().to_lowercase()),
                        div().child(cue.label()),
                        cue.label().into(),
                        Some(selected),
                        Action::Cue(cue),
                    ),
                    selected,
                    palette,
                )
                .h(px(34.)),
            );
        }
        let note = match lab.draft.source {
            Source::Device if empty => format!("No {} voice is installed on this Mac. Add one in System Settings › Accessibility › Spoken Content, then reopen Voice & audio.", lab.draft.locale.label()),
            Source::Device => "Mac voices play on this device without opening a cloud route. Session voice chat stays off until you choose a cloud provider.".into(),
            Source::GeminiLive | Source::OpenaiRealtime => match route.as_ref() {
                None => issue.clone(),
                Some(route) => lab
                    .draft
                    .server_prefs(route.cloud)
                    .destination_with_profile("the connected machine", route.label.as_deref())
                    .disclosure(),
            },
        };

        let key_note = lab.draft.source.cloud().map(|cloud| {
            let company = match cloud {
                Cloud::GeminiLive => "Google",
                Cloud::OpenaiRealtime => "OpenAI",
            };
            let directory = if caps.is_some_and(|caps| caps.voice_routes.is_some()) {
                "Choose the account for previews and the next conversation.".to_owned()
            } else if route.is_some() {
                format!("{} API key from ycoding.json · read-only", cloud.label())
            } else {
                issue.clone()
            };
            let key = route
                .as_ref()
                .and_then(|route| route.label.as_deref())
                .unwrap_or("the configured profile");
            let summaries = format!(
                "each task summary to {company} with {key} and may be billed. No screen, microphone or history is sent."
            );
            let live = if route.is_none() {
                "Off: Live control summaries are spoken with this Mac’s voice and never sent to a provider for speech.".to_owned()
            } else if lab.draft.live_cloud {
                format!("Live control sends {summaries}")
            } else {
                format!("Off: Live control summaries are spoken with this Mac’s voice and never sent to a provider for speech. Turning it on in ··· sends {summaries}")
            };
            format!("{directory}\n{live}")
        });

        let left = div()
            .flex_1()
            .min_w_0()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.))
                    .child(sources)
                    .children(account),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.))
                    .pt(px(20.))
                    .pb(px(12.))
                    .child(
                        div()
                            .id("voice-lab-heading-voice")
                            .role(Role::Heading)
                            .aria_label("Voices")
                            .text_size(px(20.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Voices"),
                    )
                    .children(fixed_key)
                    .child(locale),
            )
            .child(list);
        let right = div()
            .flex_1()
            .min_w_0()
            .child(hero)
            .children(
                (host.screen == Some(VoiceScreen::VoiceBusy))
                    .then(|| self.recovery_panel(lab, &bars, route.is_some(), palette)),
            )
            .children(error)
            .children(consent)
            .child(choice_row("Persona").pt(px(24.)).child(personas))
            .child(
                div()
                    .pl(px(112.))
                    .pt(px(12.))
                    .pb(px(26.))
                    .border_b_1()
                    .border_color(rgb(palette.divider))
                    .text_size(px(14.))
                    .text_color(soft)
                    .child(lab.draft.persona.summary()),
            )
            .child(choice_row("Sounds").pt(px(24.)).child(cues));
        let blocking_note = (empty || blocked.is_some()).then(|| note.clone());
        let source_note = div()
            .id("voice-lab-source-note")
            .scene_probe("voice-lab-source-note")
            .role(Role::Status)
            .aria_label(
                key_note
                    .as_ref()
                    .map_or_else(|| note.clone(), |key| format!("{note}\n{key}")),
            )
            .pt(px(8.))
            .text_size(px(14.))
            .text_color(soft)
            .when(blocking_note.is_none(), |source| source.child(note))
            .children(key_note.map(|key| {
                div()
                    .id("voice-lab-key")
                    .scene_probe("voice-lab-key")
                    .pt(px(8.))
                    .child(key)
            }));
        let right = right
            .children(blocking_note.map(|note| {
                div()
                    .pt(px(24.))
                    .text_size(px(14.))
                    .text_color(soft)
                    .child(note)
            }))
            .child(settings_pages::PrefMore::new(
                "voice-lab-source-more",
                vec![source_note.into_any_element()],
                palette,
            ));

        div()
            .id("voice-lab")
            .scene_probe("voice-lab")
            .role(Role::Group)
            .aria_label("Voice & audio")
            .track_focus(&host.focus)
            .occlude()
            .absolute()
            .inset_0()
            .flex()
            .flex_col()
            .bg(rgb(palette.canvas))
            .text_color(rgb(palette.ink))
            .child(header)
            .child(
                scroll_viewport(div(), "voice-lab-body")
                    .px(px(40.))
                    .py(px(56.))
                    .child(
                        div()
                            .w_full()
                            .max_w(px(PAGE_WIDTH))
                            .mx_auto()
                            .child(title)
                            .child(
                                div()
                                    .flex()
                                    .items_start()
                                    .gap(px(COLUMN_GAP))
                                    .pt(px(32.))
                                    .child(left)
                                    .child(right),
                            ),
                    ),
            )
            .into_any_element()
    }
}
