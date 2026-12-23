use gpui::{Div, FontWeight, div, prelude::*, px, rgb};

use super::{Action, Desktop, account, column, settings_pages, view};
use crate::management;
use crate::presentation::ShellPalette;
use crate::ui::{Connection, ConnectionPhase, Intent, Mode, Page};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Card {
    Start,
    SignIn,
    Invitation,
    Pairing,
    Recovery,
}

impl Card {
    pub(super) fn for_screen(id: usize, connection: &Connection) -> Option<Self> {
        match id {
            64 => Some(Self::Start),
            65 => Some(Self::SignIn),
            66 => Some(Self::Invitation),
            67 => Some(Self::Pairing),
            68 if matches!(
                connection.phase,
                ConnectionPhase::Reconnecting | ConnectionPhase::Failed(_)
            ) =>
            {
                Some(Self::Recovery)
            }
            _ => None,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) enum Identity {
    Loading,
    SignedOut,
    SigningIn,
    SignedIn,
    Failed(String),
    Unreadable(String),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Step {
    Workspace,
    SignIn,
    CancelSignIn,
    RetryAccount,
    RefreshAccount,
    Account,
    Machine,
    Reconnect,
    RemotePairing,
}

impl Step {
    fn id(self) -> &'static str {
        match self {
            Self::Workspace => "access-workspace",
            Self::SignIn => "access-sign-in",
            Self::CancelSignIn => "access-cancel-sign-in",
            Self::RetryAccount => "access-retry-account",
            Self::RefreshAccount => "access-refresh-account",
            Self::Account => "access-account",
            Self::Machine => "access-machine",
            Self::Reconnect => "access-reconnect",
            Self::RemotePairing => "access-remote-pairing",
        }
    }

    fn action(self) -> Action {
        match self {
            Self::Workspace => Action::Intent(Intent::Show(Page::Chat)),
            Self::SignIn => Action::Account(account::Action::SignIn),
            Self::CancelSignIn => Action::Account(account::Action::CancelSignIn),
            Self::RetryAccount => Action::Account(account::Action::Retry),
            Self::RefreshAccount => Action::Account(account::Action::Refresh),
            Self::Account => Action::SettingsPage(63),
            Self::Machine => Action::SettingsPage(59),
            Self::Reconnect => Action::Intent(Intent::RetryConnection),
            Self::RemotePairing => Action::System(management::Tab::RemotePairing),
        }
    }
}

#[derive(Debug, Eq, PartialEq)]
pub(super) struct Face {
    pub(super) title: &'static str,
    pub(super) heading: &'static str,
    pub(super) detail: String,
    pub(super) steps: Vec<(Step, &'static str)>,
}

pub(super) fn face(
    card: Card,
    connection: &Connection,
    identity: &Identity,
    pairing_issued: bool,
) -> Face {
    let connected = connection.revision().is_some();
    let (title, heading, detail, steps) = match card {
        Card::Start => {
            let backend = match connection.mode {
                Some(Mode::Own) => "Own backend",
                Some(Mode::Shared) => "Shared backend",
                None => "No backend",
            };
            let status = match &connection.phase {
                ConnectionPhase::Ready { .. } => "connected",
                ConnectionPhase::Connecting => "connecting\u{2026}",
                ConnectionPhase::Reconnecting => "reconnecting\u{2026}",
                ConnectionPhase::Disconnecting => "disconnecting\u{2026}",
                ConnectionPhase::Failed(_) => "connection failed",
                ConnectionPhase::Idle => "not connected",
            };
            let mut steps = vec![(Step::Workspace, "Open workspace")];
            if *identity == Identity::SignedOut {
                steps.push((Step::SignIn, "Sign in"));
            }
            steps.push((Step::Machine, "Machine & pairing"));
            (
                "Start YCoding",
                "Where are you working?",
                format!("This device \u{b7} {backend} \u{b7} {status}"),
                steps,
            )
        }
        Card::SignIn => {
            let (heading, detail, mut steps) = match identity {
                Identity::Loading => (
                    "Sign in",
                    "Reading your account\u{2026}".to_owned(),
                    Vec::new(),
                ),
                Identity::SignedOut => (
                    "Sign in",
                    "Sign in to see your registered devices. Everything else keeps working."
                        .to_owned(),
                    vec![(Step::SignIn, "Sign in")],
                ),
                Identity::SigningIn => (
                    "Waiting for the browser",
                    "Press Allow on the page that opened. It expires after 5 minutes.".to_owned(),
                    vec![(Step::CancelSignIn, "Cancel")],
                ),
                Identity::SignedIn => (
                    "Signed in",
                    "This device is signed in to YCoding Remote.".to_owned(),
                    vec![(Step::Account, "Account & devices")],
                ),
                Identity::Failed(reason) => (
                    "Account unavailable",
                    reason.clone(),
                    vec![(Step::RefreshAccount, "Refresh")],
                ),
                Identity::Unreadable(reason) => (
                    "Account unavailable",
                    reason.clone(),
                    vec![(Step::RetryAccount, "Retry")],
                ),
            };
            steps.push((Step::Workspace, "Cancel and return"));
            ("Sign in", heading, detail, steps)
        }
        Card::Invitation => (
            "Workspace invitation",
            "Join a workspace",
            "Open the private invitation link in your browser to review the issuer and destination before accepting."
                .to_owned(),
            vec![
                (Step::Account, "Account & devices"),
                (Step::Workspace, "Return to workspace"),
            ],
        ),
        Card::Pairing => {
            let (detail, mut steps) = if !connected {
                (
                    "Connect to a backend before pairing.",
                    vec![(Step::Machine, "Machine & pairing")],
                )
            } else if pairing_issued {
                (
                    "Enter this code on the other device.",
                    vec![(Step::RemotePairing, "Remote & pairing")],
                )
            } else {
                (
                    "No pairing code has been issued on this backend.",
                    vec![(Step::RemotePairing, "Remote & pairing")],
                )
            };
            steps.push((Step::Workspace, "Cancel"));
            (
                "Pair a device",
                "Pair this device",
                detail.to_owned(),
                steps,
            )
        }
        Card::Recovery => {
            let (heading, detail) = match &connection.phase {
                ConnectionPhase::Failed(reason) => ("Connection failed", reason.clone()),
                ConnectionPhase::Ready { .. } => {
                    ("Connected", "The connection is back.".to_owned())
                }
                ConnectionPhase::Reconnecting => (
                    "Connection interrupted",
                    connection
                        .cause
                        .clone()
                        .unwrap_or_else(|| "Trying to reach the backend again.".to_owned()),
                ),
                ConnectionPhase::Connecting
                | ConnectionPhase::Disconnecting
                | ConnectionPhase::Idle => (
                    "Connection interrupted",
                    "Waiting for the backend\u{2026}".to_owned(),
                ),
            };
            let first = if connected {
                (Step::Workspace, "Open workspace")
            } else {
                (Step::Reconnect, "Reconnect")
            };
            (
                "Connection recovery",
                heading,
                detail,
                vec![first, (Step::Machine, "Machine & pairing")],
            )
        }
    };
    Face {
        title,
        heading,
        detail,
        steps,
    }
}

impl Desktop {
    pub(super) fn access_panel(&mut self, card: Card, palette: ShellPalette) -> Div {
        let identity = match card {
            Card::Start | Card::SignIn => self.account_identity(),
            Card::Invitation | Card::Pairing | Card::Recovery => Identity::Loading,
        };
        let state = self.state.clone();
        let source = self.system_source();
        let pairing = state.connection.revision().and_then(|revision| {
            view::pairing(&state, revision, &source)
                .filter(|pairing| !self.pairing_suppressed(revision, &source, pairing))
                .filter(|pairing| pairing.active_at(management::now_ms()))
                .map(|pairing| (revision, pairing.clone()))
        });
        let face = face(card, &state.connection, &identity, pairing.is_some());
        let mut sheet = column()
            .w_full()
            .max_w(px(475.))
            .items_center()
            .gap(px(16.))
            .p(px(32.))
            .rounded(px(16.))
            .border_1()
            .border_color(rgb(palette.divider))
            .bg(rgb(palette.recess))
            .child(
                div()
                    .id("access-heading")
                    .role(gpui::Role::Heading)
                    .aria_label(face.heading)
                    .text_size(px(18.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(palette.ink))
                    .child(face.heading),
            )
            .child(
                div()
                    .text_size(px(16.))
                    .text_color(rgb(palette.secondary_ink))
                    .child(super::panels::spoken(
                        gpui::Role::Label,
                        face.detail.clone(),
                        face.detail,
                    )),
            );
        if card == Card::Pairing
            && let Some((revision, pairing)) = pairing
        {
            let revealed = self.pairing_revealed(revision, &source, &pairing);
            sheet = sheet
                .child(
                    div()
                        .font_family(crate::fonts::MONO_FAMILY)
                        .text_size(px(22.))
                        .text_color(rgb(palette.ink))
                        .child(if revealed {
                            view::safe_text(&pairing.secret)
                        } else {
                            "\u{2022}".repeat(16)
                        }),
                )
                .child(
                    div()
                        .flex()
                        .gap_2()
                        .child(settings_pages::pref_option_button(
                            self.button(
                                "access-show-pairing",
                                if revealed { "Hide code" } else { "Reveal code" },
                                Some(revealed),
                                Action::Pairing(revision, source.clone(), pairing.clone(), false),
                            ),
                            palette,
                        ))
                        .child(settings_pages::pref_option_button(
                            self.button(
                                "access-copy-pairing",
                                "Copy code",
                                None,
                                Action::Pairing(revision, source.clone(), pairing, true),
                            ),
                            palette,
                        )),
                );
        }
        for (step, label) in face.steps {
            sheet = sheet.child(settings_pages::pref_option_button(
                self.button(step.id(), label, None, step.action()),
                palette,
            ));
        }
        column()
            .size_full()
            .items_center()
            .gap(px(24.))
            .p(px(32.))
            .child(
                div()
                    .text_size(px(32.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(palette.ink))
                    .child(face.title),
            )
            .child(sheet)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn connection(phase: ConnectionPhase) -> Connection {
        Connection {
            generation: 1,
            mode: Some(Mode::Shared),
            phase,
            cause: None,
        }
    }

    fn ready() -> Connection {
        connection(ConnectionPhase::Ready {
            revision: 1,
            version: "test".into(),
            pid: 1,
        })
    }

    fn steps(face: &Face) -> Vec<Step> {
        face.steps.iter().map(|(step, _)| *step).collect()
    }

    #[test]
    fn access_screens_open_their_card_and_recovery_only_while_interrupted() {
        assert_eq!(Card::for_screen(64, &ready()), Some(Card::Start));
        assert_eq!(Card::for_screen(65, &ready()), Some(Card::SignIn));
        assert_eq!(Card::for_screen(66, &ready()), Some(Card::Invitation));
        assert_eq!(Card::for_screen(67, &ready()), Some(Card::Pairing));
        assert_eq!(Card::for_screen(68, &ready()), None);
        for phase in [
            ConnectionPhase::Reconnecting,
            ConnectionPhase::Failed("refused".into()),
        ] {
            assert_eq!(
                Card::for_screen(68, &connection(phase)),
                Some(Card::Recovery)
            );
        }
    }

    #[test]
    fn sign_in_card_states_loading_signed_out_waiting_and_failed() {
        let of = |identity| face(Card::SignIn, &ready(), &identity, false);
        assert_eq!(steps(&of(Identity::Loading)), [Step::Workspace]);
        assert_eq!(
            steps(&of(Identity::SignedOut)),
            [Step::SignIn, Step::Workspace]
        );
        assert_eq!(
            steps(&of(Identity::SigningIn)),
            [Step::CancelSignIn, Step::Workspace]
        );
        assert_eq!(of(Identity::Failed("offline".into())).detail, "offline");
    }

    #[test]
    fn invitation_card_points_to_the_private_link_and_offers_no_accept_button() {
        let card = face(Card::Invitation, &ready(), &Identity::Loading, false);
        assert_eq!(card.heading, "Join a workspace");
        assert!(card.detail.starts_with("Open the private invitation link"));
        assert_eq!(steps(&card), [Step::Account, Step::Workspace]);
    }

    #[test]
    fn pairing_and_recovery_cards_offer_only_what_the_connection_allows() {
        let offline = connection(ConnectionPhase::Failed("refused".into()));
        let unpaired = face(Card::Pairing, &offline, &Identity::Loading, false);
        assert_eq!(steps(&unpaired), [Step::Machine, Step::Workspace]);
        let empty = face(Card::Pairing, &ready(), &Identity::Loading, false);
        assert_eq!(
            empty.detail,
            "No pairing code has been issued on this backend."
        );
        let failed = face(Card::Recovery, &offline, &Identity::Loading, false);
        assert_eq!(failed.heading, "Connection failed");
        assert_eq!(failed.detail, "refused");
        assert_eq!(steps(&failed), [Step::Reconnect, Step::Machine]);
    }
}
