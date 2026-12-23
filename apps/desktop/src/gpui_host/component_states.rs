use gpui::{AnyElement, Context, Div, Role, Window, div, prelude::*, px, rgb};

use super::{Action as HostAction, Desktop, Root, column, scroll_panel};
use crate::{gpui_view, presentation::ShellPalette};

pub(super) const SCREENS: std::ops::RangeInclusive<usize> = 130..=132;

const VIEWS: [&str; 3] = ["Board", "Focus", "Timeline"];
const DENSITIES: [&str; 3] = ["Auto", "Comfortable", "Compact"];
const VOLUME_STEP: u8 = 10;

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
    Dialog,
    Work,
    Density,
    Autosave,
    View(usize),
    Quieter,
    Louder,
    Show(Data),
    Retry,
}

#[derive(Debug)]
pub(super) struct Gallery {
    pub(super) screen: Option<usize>,
    feedback: &'static str,
    working: bool,
    density: usize,
    autosave: bool,
    view: usize,
    volume: u8,
    data: Data,
}

impl Default for Gallery {
    fn default() -> Self {
        Self {
            screen: None,
            feedback: "Select an action to see feedback.",
            working: false,
            density: 0,
            autosave: true,
            view: 0,
            volume: 50,
            data: Data::Loading,
        }
    }
}

impl Gallery {
    pub(super) fn apply(&mut self, action: Action) {
        match action {
            Action::Continue => self.feedback = "Continue pressed. Nothing was sent.",
            Action::Cancel => self.feedback = "Cancelled. Nothing changed.",
            Action::Delete => self.feedback = "Delete pressed. This example removes nothing.",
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
            Action::Quieter => self.volume = self.volume.saturating_sub(VOLUME_STEP),
            Action::Louder => self.volume = (self.volume + VOLUME_STEP).min(100),
            Action::Show(data) => self.data = data,
            Action::Retry => self.data = Data::Ready,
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
            _ => ("Loading & recovery", self.gallery_recovery(palette)),
        };
        scroll_panel(
            "component-states",
            column()
                .w_full()
                .max_w(px(924.))
                .mx_auto()
                .gap_4()
                .px_6()
                .pt(px(40.))
                .pb(px(40.))
                .child(gpui_view::page_title("Component states", heading, palette))
                .child(body),
        )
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
                            .child(self.gallery_button(
                                "gallery-continue",
                                "Continue",
                                None,
                                Action::Continue,
                            ))
                            .child(self.gallery_button(
                                "gallery-cancel",
                                "Cancel",
                                None,
                                Action::Cancel,
                            ))
                            .child(
                                self.gallery_button(
                                    "gallery-delete",
                                    "Delete",
                                    None,
                                    Action::Delete,
                                )
                                .text_color(rgb(palette.danger_ink)),
                            )
                            .child(
                                div()
                                    .id("gallery-disabled")
                                    .role(Role::Button)
                                    .aria_label("Disabled, unavailable")
                                    .px_3()
                                    .py_1()
                                    .text_color(rgb(palette.tertiary_ink))
                                    .child("Disabled"),
                            ),
                    )
                    .child(
                        row()
                            .child(self.gallery_button(
                                "gallery-dialog",
                                "Open dialog",
                                None,
                                Action::Dialog,
                            ))
                            .child(self.gallery_button(
                                "gallery-work",
                                work,
                                Some(self.gallery.working),
                                Action::Work,
                            )),
                    ),
            )
            .child(gpui_view::spoken(
                Role::Status,
                self.gallery.feedback,
                self.gallery.feedback,
            ))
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
            .child(row().justify_between().child(label("View", palette)).child(
                self.gallery_button(
                    "gallery-density",
                    DENSITIES[self.gallery.density],
                    None,
                    Action::Density,
                ),
            ))
            .child(
                row()
                    .justify_between()
                    .child(label("Save changes automatically", palette))
                    .child(
                        self.gallery_button(
                            "gallery-autosave",
                            if autosave { "On" } else { "Off" },
                            Some(autosave),
                            Action::Autosave,
                        )
                        .role(Role::Switch)
                        .aria_label("Save changes automatically"),
                    ),
            )
            .child(
                row().children(VIEWS.iter().enumerate().map(|(index, view)| {
                    self.gallery_button(
                        &format!("gallery-view-{index}"),
                        view,
                        Some(self.gallery.view == index),
                        Action::View(index),
                    )
                })),
            )
            .child(
                row()
                    .child(gpui_view::spoken(
                        Role::Status,
                        format!("Volume, {} percent", self.gallery.volume),
                        format!("Volume · {}%", self.gallery.volume),
                    ))
                    .child(self.gallery_button("gallery-quieter", "Quieter", None, Action::Quieter))
                    .child(self.gallery_button("gallery-louder", "Louder", None, Action::Louder)),
            )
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
                            panel.child(row().child(self.gallery_button(
                                "gallery-retry",
                                "Retry",
                                None,
                                Action::Retry,
                            )))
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

        for _ in 0..8 {
            gallery.apply(Action::Louder);
        }
        assert_eq!(gallery.volume, 100);
        for _ in 0..12 {
            gallery.apply(Action::Quieter);
        }
        assert_eq!(gallery.volume, 0);

        assert!(contact_invalid("person@"));
        assert!(!contact_invalid("person@example.com"));
    }
}
