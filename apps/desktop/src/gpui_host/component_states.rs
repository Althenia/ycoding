use std::rc::Rc;

use gpui::{AnyElement, Context, Div, Role, Window, div, prelude::*, px, rgb};

use super::{
    Action as HostAction, Desktop, Root, column, screen_index, scroll_panel, settings_pages, shell,
};
use crate::{
    gpui_view,
    presentation::ShellPalette,
    ui::{Intent, Page},
};

pub(super) const SCREENS: std::ops::RangeInclusive<usize> = 130..=135;

const VIEWS: [&str; 3] = ["Board", "Focus", "Timeline"];
const DENSITIES: [&str; 3] = ["Auto", "Comfortable", "Compact"];
const VOLUME_STEP: u8 = 10;
const WAVEFORM: [f32; 45] = [
    2., 6., 6., 5., 2., 6., 3., 9., 14., 13., 5., 5., 2., 6., 5., 5., 9., 9., 7., 7., 2., 5., 10.,
    15., 19., 15., 7., 9., 9., 8., 3., 3., 7., 5., 2., 3., 3., 6., 6., 5., 6., 5., 2., 8., 11.,
];
const COMPOSER_STATES: [(&str, &str); 5] = [
    ("Empty", "Message YCoding\u{2026}"),
    ("Attached", "One file attached. Add a message and send."),
    ("Steer", "A Step is running. This message steers it."),
    ("Failed", "The last send failed. Your text is kept."),
    ("Sent", "Sent. The composer is empty again."),
];

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) enum Data {
    #[default]
    Loading,
    Empty,
    Offline,
    Stale,
    Error,
    Ready,
}

impl Data {
    const ALL: [Self; 6] = [
        Self::Loading,
        Self::Empty,
        Self::Offline,
        Self::Stale,
        Self::Error,
        Self::Ready,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::Loading => "Loading",
            Self::Empty => "Empty",
            Self::Offline => "Offline",
            Self::Stale => "Stale",
            Self::Error => "Error",
            Self::Ready => "Ready",
        }
    }

    fn message(self) -> &'static str {
        match self {
            Self::Loading => "Loading the example values.",
            Self::Empty => "Nothing has been recorded yet.",
            Self::Offline => "Offline. These are the last values received.",
            Self::Stale => "These values were received earlier and may have changed.",
            Self::Error => "The values could not be read.",
            Self::Ready => "The values are up to date.",
        }
    }

    fn keeps_values(self) -> bool {
        matches!(self, Self::Offline | Self::Stale | Self::Ready)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Action {
    Continue,
    Cancel,
    Delete,
    Undo,
    Dialog,
    Work,
    Density,
    Autosave,
    View(usize),
    Volume(u8),
    Show(Data),
    Retry,
    Composer(usize),
    Sheet,
    Menu,
    Notice,
    Level(bool),
}

#[derive(Debug)]
pub(super) struct Gallery {
    pub(super) screen: Option<usize>,
    feedback: &'static str,
    working: bool,
    undoable: bool,
    density: usize,
    autosave: bool,
    view: usize,
    volume: u8,
    data: Data,
    composer: usize,
    sheet_open: bool,
    menu_open: bool,
    high_level: bool,
}

impl Default for Gallery {
    fn default() -> Self {
        Self {
            screen: None,
            feedback: "Select an action to see feedback.",
            working: false,
            undoable: false,
            density: 0,
            autosave: true,
            view: 0,
            volume: 50,
            data: Data::Loading,
            composer: 0,
            sheet_open: false,
            menu_open: false,
            high_level: false,
        }
    }
}

impl Gallery {
    pub(super) fn apply(&mut self, action: Action) {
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
            Action::Density => self.density = (self.density + 1) % DENSITIES.len(),
            Action::Autosave => self.autosave = !self.autosave,
            Action::View(view) => self.view = view.min(VIEWS.len() - 1),
            Action::Volume(volume) => self.volume = volume.min(100),
            Action::Show(data) => self.data = data,
            Action::Retry => self.data = Data::Ready,
            Action::Composer(state) => self.composer = state.min(COMPOSER_STATES.len() - 1),
            Action::Sheet => self.sheet_open = !self.sheet_open,
            Action::Menu => self.menu_open = !self.menu_open,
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

fn row() -> Div {
    div().flex().flex_wrap().items_center().gap_2()
}

fn label(text: &'static str, palette: ShellPalette) -> Div {
    div()
        .text_size(px(13.))
        .text_color(rgb(palette.secondary_ink))
        .child(text)
}

fn sheet(palette: ShellPalette) -> Div {
    column()
        .gap_4()
        .p_6()
        .rounded(px(14.))
        .border_1()
        .border_color(rgb(palette.divider))
        .bg(rgb(palette.sheet))
}

impl Desktop {
    pub(super) fn open_gallery_dialog(&mut self, window: &mut Window, cx: &mut Context<Root>) {
        self.prompt(
            "Example dialog",
            "This dialog shows focus and dismissal. It changes nothing.",
            &["Close"],
            window,
            cx,
            |_, _, _| {},
        );
    }

    pub(super) fn gallery_panel(
        &mut self,
        screen: usize,
        palette: ShellPalette,
        window: &mut Window,
        cx: &mut Context<Root>,
    ) -> AnyElement {
        let (heading, body) = match screen {
            130 => ("Buttons & feedback", self.gallery_buttons(palette)),
            131 => (
                "Inputs & selectors",
                self.gallery_inputs(palette, window, cx),
            ),
            133 => ("Overlays & sheets", self.gallery_overlays(palette)),
            134 => ("Composer states", self.gallery_composer(palette)),
            135 => ("Motion & typography", self.gallery_motion(palette)),
            _ => ("Loading & recovery", self.gallery_recovery(palette)),
        };
        let rail = self.pages_rail(screen, window, cx, palette);
        let page = scroll_panel(
            "component-states",
            column()
                .w_full()
                .max_w(px(760.))
                .mx_auto()
                .gap(px(20.))
                .px(px(40.))
                .py(px(36.))
                .child(screen_index::v3_head("Component states", heading, palette))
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

    fn gallery_button(
        &self,
        id: &str,
        text: &str,
        pressed: Option<bool>,
        action: Action,
    ) -> gpui::Stateful<Div> {
        self.button(id, text, pressed, HostAction::Gallery(action))
    }

    fn filled_button(
        &self,
        id: &str,
        text: &str,
        action: Action,
        fill: u32,
        ink: u32,
        palette: ShellPalette,
    ) -> gpui::Stateful<Div> {
        self.gallery_button(id, text, None, action)
            .px(px(14.))
            .py(px(7.))
            .rounded(px(9.))
            .border_1()
            .border_color(rgb(palette.divider))
            .bg(rgb(fill))
            .text_color(rgb(ink))
    }

    fn gallery_buttons(&self, palette: ShellPalette) -> AnyElement {
        let work = if self.gallery.working {
            "Stop work"
        } else {
            "Start work"
        };
        column()
            .gap_3()
            .child(
                sheet(palette)
                    .child(label("Actions", palette))
                    .child(
                        row()
                            .child(self.filled_button(
                                "gallery-continue",
                                "Continue",
                                Action::Continue,
                                palette.accent_solid,
                                palette.on_accent,
                                palette,
                            ))
                            .child(self.filled_button(
                                "gallery-cancel",
                                "Cancel",
                                Action::Cancel,
                                palette.sheet,
                                palette.ink,
                                palette,
                            ))
                            .child(self.filled_button(
                                "gallery-delete",
                                "Delete",
                                Action::Delete,
                                palette.danger_graphic,
                                palette.chrome,
                                palette,
                            ))
                            .child(
                                div()
                                    .id("gallery-disabled")
                                    .role(Role::Button)
                                    .aria_label("Disabled, unavailable")
                                    .px(px(14.))
                                    .py(px(7.))
                                    .rounded(px(9.))
                                    .border_1()
                                    .border_color(rgb(palette.divider))
                                    .text_color(rgb(palette.tertiary_ink))
                                    .child("Disabled"),
                            ),
                    )
                    .child(
                        row()
                            .child(self.filled_button(
                                "gallery-dialog",
                                "Open dialog",
                                Action::Dialog,
                                palette.sheet,
                                palette.ink,
                                palette,
                            ))
                            .child(self.filled_button(
                                "gallery-work",
                                work,
                                Action::Work,
                                palette.sheet,
                                palette.ink,
                                palette,
                            ))
                            .child(self.button(
                                "gallery-cue",
                                "Play cue",
                                None,
                                HostAction::Voice(super::voice::Action::PlayCue),
                            )),
                    ),
            )
            .child(
                row()
                    .child(gpui_view::spoken(
                        Role::Status,
                        self.gallery.feedback,
                        self.gallery.feedback,
                    ))
                    .children(self.gallery.undoable.then(|| {
                        self.filled_button(
                            "gallery-undo",
                            "Undo",
                            Action::Undo,
                            palette.sheet,
                            palette.ink,
                            palette,
                        )
                    })),
            )
            .into_any_element()
    }

    fn gallery_inputs(
        &mut self,
        palette: ShellPalette,
        window: &mut Window,
        cx: &mut Context<Root>,
    ) -> AnyElement {
        let workspace = self.field("gallery-workspace", "Project name", "", None, window, cx);
        let contact = self.field("gallery-contact", "Contact", "person@", None, window, cx);
        let invalid = contact_invalid(&self.field_text("gallery-contact"));
        let frame = |field: AnyElement, edge: u32| {
            div()
                .w_full()
                .h(px(40.))
                .px_3()
                .flex()
                .items_center()
                .rounded(px(10.))
                .border_1()
                .border_color(rgb(edge))
                .bg(rgb(palette.recess))
                .child(div().flex_1().min_w_0().child(field))
        };
        let autosave = self.gallery.autosave;
        column()
            .gap_3()
            .child(label("Workspace", palette))
            .child(frame(workspace, palette.field_edge))
            .child(label("Contact", palette))
            .child(frame(
                contact,
                if invalid {
                    palette.danger_graphic
                } else {
                    palette.field_edge
                },
            ))
            .when(invalid, |page| {
                page.child(
                    gpui_view::spoken(
                        Role::Status,
                        "Enter a complete address.",
                        "Enter a complete address.",
                    )
                    .text_color(rgb(palette.danger_ink)),
                )
            })
            .child(label("Machine", palette))
            .child(
                div()
                    .h(px(40.))
                    .px_3()
                    .flex()
                    .items_center()
                    .rounded(px(10.))
                    .border_1()
                    .border_color(rgb(palette.divider))
                    .text_color(rgb(palette.tertiary_ink))
                    .child(gpui_view::spoken(
                        Role::Label,
                        "Machine, managed by this workspace, unavailable",
                        "Managed by this workspace",
                    )),
            )
            .child(
                row()
                    .justify_between()
                    .child(label("View", palette))
                    .child(self.filled_button(
                        "gallery-density",
                        &format!("{} \u{25be}", DENSITIES[self.gallery.density]),
                        Action::Density,
                        palette.sheet,
                        palette.ink,
                        palette,
                    )),
            )
            .child(
                row()
                    .justify_between()
                    .child(label("Save changes automatically", palette))
                    .child(settings_pages::pref_toggle_button(
                        "gallery-autosave".into(),
                        "Save changes automatically".into(),
                        autosave,
                        true,
                        palette,
                        {
                            let sender = self.sender.clone();
                            Rc::new(move || {
                                let _ = sender.try_send(HostAction::Gallery(Action::Autosave));
                            })
                        },
                    )),
            )
            .child(
                div()
                    .flex()
                    .self_start()
                    .p(px(3.))
                    .gap(px(2.))
                    .rounded(px(10.))
                    .border_1()
                    .border_color(rgb(palette.divider))
                    .children(VIEWS.iter().enumerate().map(|(index, view)| {
                        self.gallery_button(
                            &format!("gallery-view-{index}"),
                            view,
                            Some(self.gallery.view == index),
                            Action::View(index),
                        )
                        .px(px(22.))
                        .py(px(5.))
                        .rounded(px(7.))
                        .when(self.gallery.view == index, |view| {
                            view.bg(rgb(palette.current))
                        })
                    })),
            )
            .child(gpui_view::spoken(
                Role::Status,
                format!("Volume, {} percent", self.gallery.volume),
                format!("Volume · {}%", self.gallery.volume),
            ))
            .child(div().flex().w_full().children((1..=10_u8).map(|step| {
                let level = step * VOLUME_STEP;
                self.gallery_button(
                    &format!("gallery-volume-{level}"),
                    "",
                    None,
                    Action::Volume(level),
                )
                .aria_label(format!("Set volume to {level} percent"))
                .flex_1()
                .h(px(8.))
                .px_0()
                .py_0()
                .rounded_none()
                .relative()
                .bg(rgb(if level <= self.gallery.volume {
                    palette.accent_solid
                } else {
                    palette.divider
                }))
                .when(
                    level == self.gallery.volume.div_ceil(VOLUME_STEP) * VOLUME_STEP,
                    |track| {
                        track.child(
                            div()
                                .debug_selector(|| "gallery-volume-handle".into())
                                .absolute()
                                .right_0()
                                .top(px(-4.))
                                .size(px(16.))
                                .rounded_full()
                                .border_2()
                                .border_color(rgb(palette.accent_solid))
                                .bg(rgb(palette.sheet)),
                        )
                    },
                )
            })))
            .into_any_element()
    }

    fn plain_button(
        &self,
        id: &str,
        text: &str,
        action: Action,
        palette: ShellPalette,
    ) -> gpui::Stateful<Div> {
        self.filled_button(id, text, action, palette.sheet, palette.ink, palette)
    }

    fn gallery_overlays(&self, palette: ShellPalette) -> AnyElement {
        column()
            .gap_4()
            .child(
                sheet(palette)
                    .child(label("Overlay controls", palette))
                    .child(
                        row()
                            .child(self.plain_button(
                                "gallery-dialog",
                                "Open dialog",
                                Action::Dialog,
                                palette,
                            ))
                            .child(self.plain_button(
                                "gallery-sheet",
                                "Bottom sheet",
                                Action::Sheet,
                                palette,
                            ))
                            .child(self.plain_button(
                                "gallery-menu",
                                "\u{22ef} Menu",
                                Action::Menu,
                                palette,
                            ))
                            .child(self.plain_button(
                                "gallery-notice",
                                "Show notice",
                                Action::Notice,
                                palette,
                            )),
                    )
                    .when(self.gallery.menu_open, |panel| {
                        panel.child(row().child(self.plain_button(
                            "gallery-menu-close",
                            "Close menu",
                            Action::Menu,
                            palette,
                        )))
                    }),
            )
            .when(self.gallery.sheet_open, |page| {
                page.child(
                    sheet(palette)
                        .debug_selector(|| "gallery-bottom-sheet".into())
                        .child(label("Bottom sheet", palette))
                        .child(row().child(self.plain_button(
                            "gallery-sheet-close",
                            "Close",
                            Action::Sheet,
                            palette,
                        ))),
                )
            })
            .child(gpui_view::spoken(
                Role::Status,
                self.gallery.feedback,
                self.gallery.feedback,
            ))
            .into_any_element()
    }

    fn gallery_composer(&self, palette: ShellPalette) -> AnyElement {
        let current = self.gallery.composer;
        column()
            .gap_4()
            .child(
                row().children(
                    COMPOSER_STATES
                        .iter()
                        .enumerate()
                        .map(|(index, (name, _))| {
                            self.gallery_button(
                                &format!("gallery-composer-{name}"),
                                name,
                                Some(current == index),
                                Action::Composer(index),
                            )
                        }),
                ),
            )
            .child(
                sheet(palette)
                    .child(
                        div()
                            .text_color(rgb(palette.secondary_ink))
                            .child(COMPOSER_STATES[current].1),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(self.icon_button(
                                "gallery-composer-attach",
                                "Show attached state",
                                super::icons::Icon::Plus,
                                palette,
                                HostAction::Gallery(Action::Composer(1)),
                            ))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(self.icon_button(
                                        "gallery-composer-voice",
                                        "Play voice cue",
                                        super::icons::Icon::Microphone,
                                        palette,
                                        HostAction::Voice(super::voice::Action::PlayCue),
                                    ))
                                    .child(self.filled_button(
                                        "gallery-composer-send",
                                        "Send",
                                        Action::Composer(COMPOSER_STATES.len() - 1),
                                        palette.accent_solid,
                                        palette.on_accent,
                                        palette,
                                    )),
                            ),
                    ),
            )
            .child(
                shell::text_action(
                    self.button(
                        "gallery-open-workspace",
                        "Open workspace",
                        None,
                        HostAction::Intent(Intent::Show(Page::Chat)),
                    ),
                    palette,
                )
                .font_weight(gpui::FontWeight::BOLD),
            )
            .into_any_element()
    }

    fn gallery_motion(&self, palette: ShellPalette) -> AnyElement {
        let level: u8 = if self.gallery.high_level { 85 } else { 31 };
        let swatches = [
            ("mint", palette.accent_solid),
            ("cyan", palette.info_graphic),
            ("lilac", palette.note_graphic),
            ("rose", palette.danger_graphic),
        ];
        column()
            .gap_4()
            .child(row().children(swatches.map(|(name, color)| {
                sheet(palette)
                    .flex_1()
                    .min_w(px(140.))
                    .child(div().h(px(50.)).w_full().rounded(px(10.)).bg(rgb(color)))
                    .child(label(name, palette))
            })))
            .child(
                sheet(palette)
                    .child(label("JETBRAINS MONO \u{b7} 12", palette))
                    .child(div().text_size(px(34.)).child("Geist \u{b7} Heading"))
                    .child(label("Text stays clear as the workspace updates.", palette))
                    .child(
                        div()
                            .id("gallery-waveform")
                            .debug_selector(|| "gallery-waveform".into())
                            .role(Role::Image)
                            .aria_label("Waveform sample")
                            .flex()
                            .items_center()
                            .gap(px(2.))
                            .h(px(20.))
                            .w_full()
                            .children(WAVEFORM.map(|height| {
                                div()
                                    .flex_1()
                                    .h(px(height))
                                    .rounded(px(1.))
                                    .bg(rgb(palette.accent_solid))
                            })),
                    )
                    .child(
                        div()
                            .h(px(8.))
                            .w_full()
                            .rounded(px(4.))
                            .bg(rgb(palette.divider))
                            .child(
                                div()
                                    .h_full()
                                    .w(gpui::relative(f32::from(level) / 100.))
                                    .rounded(px(4.))
                                    .bg(rgb(palette.accent_solid)),
                            ),
                    )
                    .child(
                        row().children([(false, "31%"), (true, "85%")].map(|(high, text)| {
                            self.gallery_button(
                                &format!("gallery-level-{text}"),
                                text,
                                Some(self.gallery.high_level == high),
                                Action::Level(high),
                            )
                        })),
                    ),
            )
            .child(self.button(
                "gallery-motion-preferences",
                "Motion preferences",
                None,
                HostAction::SettingsPage(49),
            ))
            .into_any_element()
    }

    fn gallery_recovery(&self, palette: ShellPalette) -> AnyElement {
        let data = self.gallery.data;
        column()
            .gap_4()
            .child(row().children(Data::ALL.into_iter().map(|option| {
                self.gallery_button(
                    &format!("gallery-data-{}", option.label()),
                    option.label(),
                    Some(data == option),
                    Action::Show(option),
                )
            })))
            .child(
                sheet(palette)
                    .child(gpui_view::spoken(
                        Role::Status,
                        data.message(),
                        data.message(),
                    ))
                    .when(data == Data::Loading, |panel| {
                        panel.children([340., 737., 633., 555.].map(|width| {
                            div()
                                .h(px(16.))
                                .w_full()
                                .max_w(px(width))
                                .rounded(px(8.))
                                .bg(rgb(palette.hover))
                        }))
                    })
                    .when(data.keeps_values(), |panel| {
                        panel
                            .child(label("Sessions: 3", palette))
                            .child(label("Waiting for you: 1", palette))
                    })
                    .when(
                        matches!(data, Data::Loading | Data::Offline | Data::Error),
                        |panel| {
                            panel.child(
                                row().child(
                                    shell::text_action(
                                        self.gallery_button(
                                            "gallery-retry",
                                            "Retry",
                                            None,
                                            Action::Retry,
                                        ),
                                        palette,
                                    )
                                    .font_weight(gpui::FontWeight::BOLD),
                                ),
                            )
                        },
                    ),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
