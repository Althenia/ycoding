use gpui::{AnyElement, Context, Div, FontWeight, Role, Window, div, prelude::*, px, rgb};

use super::{
    Action, Desktop, Root, column, icons, motion_enabled, screen_index, scroll_panel,
    settings_pages, shell, voice,
};
use crate::{
    gpui_view::{self, SceneProbe as _},
    presentation::ShellPalette,
    ui::{Read, SendOutcome, State},
    view::{self, DraftEditor},
};

pub(super) const SCREENS: std::ops::RangeInclusive<usize> = 130..=135;

const WAVEFORM: [f32; 45] = [
    2., 6., 6., 5., 2., 6., 3., 9., 14., 13., 5., 5., 2., 6., 5., 5., 9., 9., 7., 7., 2., 5., 10.,
    15., 19., 15., 7., 9., 9., 8., 3., 3., 7., 5., 2., 3., 3., 6., 6., 5., 6., 5., 2., 8., 11.,
];
fn destinations(screen: usize) -> &'static [usize] {
    match screen {
        130 => &[71, 8, 73],
        131 => &[49, 35, 51, 77],
        132 => &[117, 68, 110],
        133 => &[38, 4, 6, 70],
        134 => &[1, 34, 75],
        135 => &[49, 56, 30],
        _ => &[],
    }
}

fn recovery(state: &State) -> String {
    let status = match &state.usage {
        Read::Loading => crate::usage::Freshness::Loading.label(false),
        Read::Unavailable => "Open Usage to read the report".into(),
        Read::Failed(error) => format!("{} · Open Usage to retry", view::safe_text(error)),
        Read::Ready(read) => {
            let current = Some(read.revision) == state.connection.revision();
            let freshness = if current {
                read.value.freshness
            } else {
                crate::usage::Freshness::Stale
            };
            read.value
                .freshness_label(freshness, current && read.value.preparing)
        }
    };
    format!("{} · {status}", state.usage_query.view.label())
}

fn composer_status(state: &State, draft: &DraftEditor) -> String {
    let session = state.chat.selected_session.as_ref();
    let message = if draft.has_images() || !draft.picks().is_empty() || !draft.evidence.is_empty() {
        "Draft with attachments"
    } else if draft.unsendable() {
        "Empty composer"
    } else if state
        .chat
        .session
        .as_ref()
        .is_some_and(|row| Some(&row.id) == session && row.status_known && row.running)
    {
        "Draft · Steer or add a message"
    } else {
        "Unsent draft"
    };
    let Some(send) = state.send.as_ref().filter(|send| {
        session == Some(&send.ids.session_id) && state.connection.revision() == Some(send.revision)
    }) else {
        return message.into();
    };
    let status = match &send.outcome {
        SendOutcome::Pending => "Sending…".into(),
        SendOutcome::Confirmed => "Last message sent".into(),
        SendOutcome::Unconfirmed(reason) => {
            let next = if state.retry_send.as_ref() == Some(&send.ids.message_id) {
                "Open Focus to retry"
            } else {
                "Check delivery in Focus"
            };
            format!("{} · {next}", view::safe_text(reason))
        }
    };
    format!("{message} · {status}")
}

fn sheet(palette: ShellPalette) -> Div {
    shell::paper(column().gap(px(14.)).p_6(), palette).rounded(px(16.))
}

fn row() -> Div {
    div().flex().flex_wrap().items_center().gap_2()
}

fn motion_sample(palette: ShellPalette) -> Div {
    let swatches = [
        ("Action", palette.accent_solid),
        ("Info", palette.info_graphic),
        ("Note", palette.note_graphic),
        ("Danger", palette.danger_graphic),
    ];
    column()
        .gap_4()
        .child(row().children(swatches.map(|(name, color)| {
            sheet(palette)
                .flex_1()
                .min_w(px(120.))
                .p_4()
                .child(div().h(px(50.)).w_full().rounded(px(10.)).bg(rgb(color)))
                .child(
                    gpui_view::spoken(Role::Label, name, name)
                        .text_color(rgb(palette.secondary_ink))
                        .text_size(px(13.)),
                )
        })))
        .child(
            sheet(palette)
                .child(
                    shell::mono()
                        .text_size(px(12.))
                        .text_color(rgb(palette.secondary_ink))
                        .child("JETBRAINS MONO · 12"),
                )
                .child(
                    div()
                        .text_size(gpui::rems(2.))
                        .line_height(gpui::rems(2.4))
                        .child("Geist · Heading"),
                )
                .child(
                    div()
                        .text_size(gpui::rems(1.))
                        .child("Waveform sample · static"),
                )
                .child(
                    div()
                        .id("component-waveform")
                        .role(Role::Image)
                        .aria_label("Static waveform sample")
                        .flex()
                        .items_center()
                        .gap(px(2.))
                        .h(px(20.))
                        .w_full()
                        .children(WAVEFORM.map(|height| {
                            div()
                                .flex_1()
                                .min_w_0()
                                .h(px(height))
                                .rounded(px(1.))
                                .bg(rgb(palette.accent_solid))
                        })),
                ),
        )
}

fn links(screen: usize, sender: &async_channel::Sender<Action>, palette: ShellPalette) -> Div {
    let mut actions = row();
    for &id in destinations(screen) {
        let entry = screen_index::entry(id).expect("component destination");
        let send = sender.clone();
        let button = gpui_view::action_button(
            format!("component-{screen}-open-{id}"),
            entry.label.into(),
            entry.label.into(),
            None,
            std::rc::Rc::new(move || {
                let _ = send.try_send(Action::OpenScreen(id));
            }),
        );
        actions = actions.child(settings_pages::pref_option_button(button, palette));
    }
    actions
}

impl Desktop {
    pub(super) fn component_panel(
        &mut self,
        screen: usize,
        palette: ShellPalette,
        window: &mut Window,
        cx: &mut Context<Root>,
    ) -> AnyElement {
        let entry = screen_index::entry(screen).expect("component page");
        let width = self.viewport.get().0;
        let narrow = width <= 760.;
        let inset = if narrow {
            18.
        } else {
            (width * 0.051).clamp(22., 100.)
        };
        let top = if narrow {
            24.
        } else {
            (width * 0.04).clamp(26., 55.)
        };
        let title_size = (width * 0.024).clamp(27., 34.);
        let head = row()
            .justify_between()
            .child(
                column()
                    .gap(px(8.))
                    .child(
                        shell::mono()
                            .text_size(px(11.))
                            .line_height(px(23.))
                            .text_color(rgb(palette.secondary_ink))
                            .child(entry.group.to_uppercase()),
                    )
                    .child(
                        gpui_view::says(
                            div()
                                .font_weight(FontWeight(530.))
                                .text_size(px(title_size))
                                .line_height(px(title_size * 1.2)),
                            Role::Heading,
                            entry.label,
                        )
                        .scene_probe("component-heading"),
                    ),
            )
            .child(self.icon_button(
                "component-commands",
                "Commands",
                icons::Icon::Command,
                palette,
                Action::Palette,
            ));
        let state = &self.state;
        let (heading, detail) = match screen {
            130 => (
                "Actions",
                if state.session_action.busy {
                    "Submitting command…".into()
                } else if let Some(note) = state
                    .session_action
                    .uncertain
                    .as_ref()
                    .or(state.session_action.note.as_ref())
                {
                    view::safe_text(note)
                } else {
                    view::connection_status(&state.connection)
                },
            ),
            131 => (
                "Workspace",
                format!(
                    "{} · {} pt · {}",
                    self.appearance.theme,
                    self.appearance.text_size.points(),
                    if self.appearance.compact {
                        "Compact"
                    } else {
                        "Comfortable"
                    }
                ),
            ),
            132 => ("Usage", recovery(state)),
            133 => (
                "Overlay controls",
                self.notice
                    .as_deref()
                    .or(state.notice.as_deref())
                    .map(view::safe_text)
                    .unwrap_or_else(|| "Escape closes the active overlay.".into()),
            ),
            134 => ("Current draft", composer_status(state, &self.draft)),
            135 => (
                "Motion preferences",
                format!(
                    "{} · {}",
                    if motion_enabled(self.appearance.animations, window, cx) {
                        "Motion on"
                    } else {
                        "Motion off"
                    },
                    view::safe_text(self.voice.status())
                ),
            ),
            _ => unreachable!(),
        };
        let mut actions = links(screen, &self.sender, palette);
        if matches!(screen, 130 | 134 | 135) {
            let cue = if self.voice.prefs.cue == crate::voice_audio::Cue::Off {
                gpui_view::disabled_button("component-cue".into(), "Cues off", "Play cue".into())
            } else if self.voice.tryout.is_some() || self.voice.lab.is_some() {
                gpui_view::disabled_button(
                    "component-cue".into(),
                    "Preview busy",
                    "Play cue".into(),
                )
            } else {
                settings_pages::pref_option_button(
                    self.button(
                        "component-cue",
                        "Play cue",
                        None,
                        Action::Voice(voice::Action::PlayCue),
                    ),
                    palette,
                )
            };
            actions = actions.child(cue);
        }
        if screen == 133 {
            actions = actions.child(settings_pages::pref_option_button(
                self.button(
                    "component-palette",
                    "Command palette",
                    None,
                    Action::Palette,
                ),
                palette,
            ));
        }
        let body = column()
            .w_full()
            .max_w(px(945.))
            .mx_auto()
            .gap(px(if narrow { 14. } else { 25. }))
            .scene_probe("component-details")
            .child(head)
            .when(screen == 135, |body| body.child(motion_sample(palette)))
            .child(
                sheet(palette)
                    .child(gpui_view::says(
                        div().text_size(px(19.)).font_weight(FontWeight::SEMIBOLD),
                        Role::Heading,
                        heading,
                    ))
                    .child(actions)
                    .child(gpui_view::says(
                        div()
                            .min_w_0()
                            .whitespace_normal()
                            .text_color(rgb(palette.secondary_ink))
                            .text_size(gpui::rems(0.875))
                            .line_height(gpui::rems(1.3)),
                        Role::Status,
                        detail,
                    )),
            );
        let rail = self.pages_rail(screen, window, cx, palette);
        let page = scroll_panel(
            "component-states",
            div()
                .w_full()
                .px(px(inset))
                .pt(px(top))
                .pb(px(72.))
                .child(body),
        );
        div()
            .flex()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .children(rail)
            .child(page)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn revamp_draft_and_delivery_require_matching_session_and_revision() {
        use crate::ui::{ConnectionPhase, DraftIds, SendResult};
        let mut state = State::default();
        let mut draft = DraftEditor::default();
        assert_eq!(composer_status(&state, &draft), "Empty composer");
        draft.edit("private message".into());
        state.chat.selected_session = Some("ses_active".into());
        state.connection.phase = ConnectionPhase::Ready {
            revision: 9,
            version: "test".into(),
            pid: 9,
        };
        state.send = Some(SendResult {
            revision: 9,
            attempt: 1,
            ids: DraftIds {
                session_id: "ses_other".into(),
                message_id: "msg_one".into(),
            },
            outcome: SendOutcome::Unconfirmed("Delivery not confirmed".into()),
        });
        assert_eq!(composer_status(&state, &draft), "Unsent draft");
        state.send.as_mut().unwrap().ids.session_id = "ses_active".into();
        assert!(composer_status(&state, &draft).contains("Check delivery in Focus"));
        state.retry_send = Some("msg_one".into());
        assert!(composer_status(&state, &draft).contains("Open Focus to retry"));
        state.connection.phase = ConnectionPhase::Reconnecting;
        assert_eq!(composer_status(&state, &draft), "Unsent draft");
        assert_eq!(draft.text(), "private message");
    }

    #[gpui::test]
    fn revamp_component_routes_use_only_named_consumers(cx: &mut gpui::TestAppContext) {
        struct Routes(usize, async_channel::Sender<super::Action>);
        impl gpui::Render for Routes {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                links(
                    self.0,
                    &self.1,
                    crate::presentation::shell_palette("dark", true),
                )
            }
        }
        macro_rules! targets {
            ($screen:literal, $($id:literal),+) => {
                ($screen, [$(($id, concat!("component-", $screen, "-open-", $id))),+].as_slice())
            };
        }
        for (screen, expected) in [
            targets!(130, 71, 8, 73),
            targets!(131, 49, 35, 51, 77),
            targets!(132, 117, 68, 110),
            targets!(133, 38, 4, 6, 70),
            targets!(134, 1, 34, 75),
            targets!(135, 49, 56, 30),
        ] {
            let (tx, rx) = async_channel::unbounded();
            let (_, window) = cx.add_window_view(move |_, _| Routes(screen, tx));
            window.simulate_resize(gpui::size(px(375.), px(812.)));
            assert!(rx.is_empty());
            for &(id, name) in expected {
                let rect = window.debug_bounds(name).expect("component destination");
                assert!(rect.left() >= px(0.) && rect.right() <= px(375.));
                window.simulate_click(rect.center(), Default::default());
                assert!(
                    matches!(rx.try_recv(), Ok(super::Action::OpenScreen(actual)) if actual == id)
                );
                assert!(rx.is_empty());
            }
        }
    }

    const COMPOSER_STATES: [(&str, &str); 5] = [
        ("Empty", "Message YCoding\u{2026}"),
        ("Attached", "One file attached. Add a message and send."),
        ("Steer", "A Step is running. This message steers it."),
        ("Failed", "The last send failed. Your text is kept."),
        ("Sent", "Sent. The composer is empty again."),
    ];

    #[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
    enum Data {
        #[default]
        Loading,
        Offline,
        Ready,
    }

    impl Data {
        fn keeps_values(self) -> bool {
            matches!(self, Self::Offline | Self::Ready)
        }
    }

    #[derive(Clone, Copy, Debug, Eq, PartialEq)]
    enum Action {
        Continue,
        Cancel,
        Delete,
        Undo,
        Dialog,
        Work,
        Volume(u8),
        Show(Data),
        Retry,
        Composer(usize),
        Sheet,
        Notice,
        Level(bool),
    }

    #[derive(Debug)]
    struct Gallery {
        feedback: &'static str,
        working: bool,
        undoable: bool,
        volume: u8,
        data: Data,
        composer: usize,
        sheet_open: bool,
        high_level: bool,
    }

    impl Default for Gallery {
        fn default() -> Self {
            Self {
                feedback: "Select an action to see feedback.",
                working: false,
                undoable: false,
                volume: 50,
                data: Data::Loading,
                composer: 0,
                sheet_open: false,
                high_level: false,
            }
        }
    }

    impl Gallery {
        fn apply(&mut self, action: Action) {
            if matches!(
                action,
                Action::Continue
                    | Action::Cancel
                    | Action::Delete
                    | Action::Undo
                    | Action::Dialog
                    | Action::Work
                    | Action::Notice
            ) {
                self.undoable = action == Action::Delete;
            }
            match action {
                Action::Continue => self.feedback = "Continue pressed. Nothing was sent.",
                Action::Cancel => self.feedback = "Cancelled. Nothing changed.",
                Action::Delete => self.feedback = "Delete pressed. This example removes nothing.",
                Action::Undo => self.feedback = "Delete undone. The example is as it was.",
                Action::Dialog => self.feedback = "Dialog opened.",
                Action::Work => {
                    self.working = !self.working;
                    self.feedback = if self.working {
                        "Working. Press Stop work to finish."
                    } else {
                        "Work stopped."
                    };
                }
                Action::Volume(volume) => self.volume = volume.min(100),
                Action::Show(data) => self.data = data,
                Action::Retry => self.data = Data::Ready,
                Action::Composer(state) => self.composer = state.min(COMPOSER_STATES.len() - 1),
                Action::Sheet => self.sheet_open = !self.sheet_open,
                Action::Notice => self.feedback = "Example notice. Nothing was sent.",
                Action::Level(high) => self.high_level = high,
            }
        }
    }

    fn contact_invalid(value: &str) -> bool {
        !value.split_once('@').is_some_and(|(name, domain)| {
            !name.is_empty() && domain.contains('.') && !domain.ends_with('.')
        })
    }

    #[test]
    fn revamp_component_catalog_cannot_invent_action_outcomes_in_the_live_application() {
        let source = include_str!("component_states.rs")
            .split("#[cfg(test)]")
            .next()
            .unwrap();
        for fake_outcome in [
            "Action::Retry => self.data = Data::Ready",
            "Sessions: 3",
            "Example notice",
            "The last send failed. Your text is kept.",
            "This example removes nothing.",
        ] {
            assert!(
                !source.contains(fake_outcome),
                "fabricated production state: {fake_outcome}"
            );
        }
    }

    #[test]
    fn a_destructive_example_can_be_undone_until_the_next_action() {
        let mut gallery = Gallery::default();
        assert!(!gallery.undoable);
        gallery.apply(Action::Delete);
        assert!(gallery.undoable);
        gallery.apply(Action::Undo);
        assert!(!gallery.undoable);
        assert_eq!(gallery.feedback, "Delete undone. The example is as it was.");
        for later in [
            Action::Continue,
            Action::Cancel,
            Action::Dialog,
            Action::Work,
            Action::Notice,
        ] {
            gallery.apply(Action::Delete);
            gallery.apply(later);
            assert!(!gallery.undoable);
        }
    }

    #[test]
    fn the_component_state_controls_change_only_what_they_name() {
        let mut gallery = Gallery::default();
        assert_eq!(gallery.data, Data::Loading);
        gallery.apply(Action::Retry);
        assert_eq!(gallery.data, Data::Ready);
        gallery.apply(Action::Show(Data::Offline));
        assert!(gallery.data.keeps_values());

        gallery.apply(Action::Work);
        assert!(gallery.working);
        gallery.apply(Action::Work);
        assert!(!gallery.working);
        assert_eq!(gallery.feedback, "Work stopped.");

        gallery.apply(Action::Volume(120));
        assert_eq!(gallery.volume, 100);
        gallery.apply(Action::Volume(0));
        assert_eq!(gallery.volume, 0);

        gallery.apply(Action::Composer(99));
        assert_eq!(gallery.composer, 4);
        gallery.apply(Action::Sheet);
        assert!(gallery.sheet_open);
        gallery.apply(Action::Sheet);
        assert!(!gallery.sheet_open);
        gallery.apply(Action::Level(true));
        assert!(gallery.high_level);

        assert!(contact_invalid("person@"));
        assert!(!contact_invalid("person@example.com"));
    }
}
