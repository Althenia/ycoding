use std::sync::{Arc, Mutex, PoisonError, Weak};

use async_channel::Sender;

use ycoding_client::invitation::{
    ACCOUNT, Answered, DECLINED, DESTINATION, EXPIRY, Invitation, Outcome,
};

use super::{Action as HostAction, *};
use crate::{gpui_input::SecureInput, presentation::ShellPalette};

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(super) enum Action {
    #[default]
    Review,
    Accept,
    Decline,
    Copy,
    Arrived,
}

#[derive(Default)]
enum Stage {
    #[default]
    Link,
    Unreadable,
    Review(Invitation),
    Accepting(Invitation),
    Answered(Answered),
    Declined,
}

#[derive(Default)]
struct Flow {
    stage: Stage,
}

impl Flow {
    fn review(&mut self, link: &str) {
        self.stage = Invitation::parse(link).map_or(Stage::Unreadable, Stage::Review);
    }

    fn accept(&mut self) -> Option<Invitation> {
        let invitation = match &self.stage {
            Stage::Review(invitation) => invitation,
            Stage::Answered(answered) => answered.retry.as_ref()?,
            _ => return None,
        }
        .clone();
        self.stage = Stage::Accepting(invitation.clone());
        Some(invitation)
    }

    fn settle(&mut self, outcome: Outcome) {
        if let Stage::Accepting(invitation) = &self.stage {
            self.stage = Stage::Answered(invitation.clone().answered(outcome));
        }
    }

    fn decline(&mut self) {
        if matches!(self.stage, Stage::Review(_)) {
            self.stage = Stage::Declined;
        }
    }

    fn clear(&mut self) {
        self.stage = Stage::Link;
    }
}

type Slot = Mutex<Option<Outcome>>;

fn deliver(slot: &Weak<Slot>, outcome: Outcome) {
    if let Some(slot) = slot.upgrade() {
        *slot.lock().unwrap_or_else(PoisonError::into_inner) = Some(outcome);
    }
}

#[derive(Default)]
pub(super) struct Form {
    flow: Flow,
    link: Option<SecureInput>,
    slot: Option<Arc<Slot>>,
}

impl Form {
    pub(super) fn close(&mut self) {
        self.flow.clear();
        self.link = None;
        self.slot = None;
    }

    fn act(&mut self, action: Action, wake: &Sender<HostAction>) -> Option<String> {
        match action {
            Action::Review => {
                let link = self.link.as_ref().map(SecureInput::take);
                if let Some(link) = link {
                    self.flow.review(&link);
                }
            }
            Action::Accept => {
                if let Some(invitation) = self.flow.accept() {
                    let slot = Arc::new(Slot::default());
                    let answer = Arc::downgrade(&slot);
                    self.slot = Some(slot);
                    let wake = wake.clone();
                    std::thread::spawn(move || {
                        let outcome = compio::runtime::Runtime::new()
                            .map_or(Outcome::NotSent, |runtime| {
                                runtime.block_on(invitation.accept())
                            });
                        deliver(&answer, outcome);
                        let _ = wake.try_send(HostAction::Invitation(Action::Arrived));
                    });
                }
            }
            Action::Decline => self.flow.decline(),
            Action::Copy => {
                if let Stage::Answered(Answered {
                    outcome: Outcome::Accepted(key),
                    ..
                }) = &self.flow.stage
                {
                    return Some(key.reveal().to_owned());
                }
            }
            Action::Arrived => {
                let arrived = self
                    .slot
                    .as_ref()
                    .and_then(|slot| slot.lock().unwrap_or_else(PoisonError::into_inner).take());
                if let Some(outcome) = arrived {
                    self.slot = None;
                    self.flow.settle(outcome);
                }
            }
        }
        None
    }
}

impl Desktop {
    pub(super) fn invitation_action(&mut self, action: Action, cx: &mut Context<Root>) {
        if let Some(key) = self.invitation.act(action, &self.sender) {
            cx.write_to_clipboard(gpui::ClipboardItem::new_string(key));
        }
        cx.notify();
    }

    pub(super) fn invitation_sheet(
        &mut self,
        window: &mut Window,
        cx: &mut App,
        palette: ShellPalette,
    ) -> Div {
        let line = |text: String| {
            div()
                .text_size(px(14.))
                .text_color(rgb(palette.secondary_ink))
                .child(super::panels::spoken(gpui::Role::Label, text.clone(), text))
        };
        let button = |desktop: &Self, id: &'static str, label: &'static str, action: Action| {
            settings_pages::pref_option_button(
                desktop.button(id, label, None, HostAction::Invitation(action)),
                palette,
            )
        };
        let sheet = column().w_full().items_center().gap(px(12.));
        if matches!(self.invitation.flow.stage, Stage::Link | Stage::Unreadable) {
            if self.invitation.link.is_none() {
                self.invitation.link = SecureInput::new(window, cx, "Invitation link").ok();
            }
            let field = self
                .invitation
                .link
                .as_ref()
                .filter(|_| self.appearance_dialog.is_none())
                .map(SecureInput::view);
            let unreadable = matches!(self.invitation.flow.stage, Stage::Unreadable);
            return sheet
                .child(line("Paste the invitation link. It stays hidden.".into()))
                .child(div().h(px(29.)).w_full().children(field))
                .when(unreadable, |sheet| {
                    sheet.child(line("That is not a YCoding invitation link.".into()))
                })
                .child(button(
                    self,
                    "invitation-review",
                    "Review invitation",
                    Action::Review,
                ));
        }
        self.invitation.link = None;
        match &self.invitation.flow.stage {
            Stage::Review(invitation) => sheet
                .child(line(format!("Issuer: {}", invitation.issuer())))
                .child(line(format!("Destination: {DESTINATION}")))
                .child(line(format!("Account: {ACCOUNT}")))
                .child(line(format!("Expiry: {EXPIRY}")))
                .child(button(
                    self,
                    "invitation-accept",
                    "Accept invitation",
                    Action::Accept,
                ))
                .child(button(
                    self,
                    "invitation-decline",
                    "Decline",
                    Action::Decline,
                )),
            Stage::Accepting(..) => sheet.child(line("Accepting the invitation\u{2026}".into())),
            Stage::Answered(Answered {
                sign_in_address,
                retry,
                outcome,
            }) => {
                let sheet = sheet.child(line(outcome.message().into()));
                match outcome {
                    Outcome::Accepted(key) => sheet
                        .child(
                            div()
                                .font_family(crate::fonts::MONO_FAMILY)
                                .text_color(rgb(palette.ink))
                                .child(key.reveal().to_owned()),
                        )
                        .child(line(
                            "It is shown only once. Store it somewhere safe.".into(),
                        ))
                        .child(line(format!("Sign in at {sign_in_address}")))
                        .child(button(self, "invitation-copy", "Copy", Action::Copy)),
                    _ if retry.is_some() => sheet.child(button(
                        self,
                        "invitation-retry",
                        "Try again",
                        Action::Accept,
                    )),
                    _ => sheet,
                }
            }
            Stage::Declined => sheet.child(line(DECLINED.into())),
            Stage::Link | Stage::Unreadable => sheet,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LINK: &str =
        "https://relay.invalid/remote/invite#abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNO_-";

    #[test]
    fn one_press_makes_one_request_and_decline_or_close_makes_none() {
        let mut flow = Flow::default();
        flow.review("https://relay.invalid/remote/other#x");
        assert!(matches!(flow.stage, Stage::Unreadable));
        assert!(flow.accept().is_none());
        flow.review(LINK);
        flow.decline();
        assert!(matches!(flow.stage, Stage::Declined));
        assert!(flow.accept().is_none());
        flow.review(LINK);
        flow.accept().unwrap();
        assert!(flow.accept().is_none());
        flow.clear();
        flow.settle(Outcome::Unconfirmed);
        assert!(matches!(flow.stage, Stage::Link));
        flow.review(LINK);
        flow.accept().unwrap();
        flow.settle(Outcome::Unconfirmed);
        assert!(flow.accept().is_some());
    }

    struct Issuer {
        link: String,
        answer: std::sync::mpsc::Sender<char>,
    }

    fn issuer() -> Issuer {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (answer, answers) = std::sync::mpsc::channel::<char>();
        std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = Vec::new();
            let mut chunk = [0; 4096];
            while !request.contains(&b'}') {
                let read = stream.read(&mut chunk).unwrap();
                assert!(read > 0);
                request.extend_from_slice(&chunk[..read]);
            }
            let Ok(character) = answers.recv() else {
                return;
            };
            let body = format!(r#"{{"accessKey":"{}"}}"#, character.to_string().repeat(32));
            let response = format!(
                "HTTP/1.1 201 Created\r\nconnection: close\r\ncontent-length: {}\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(response.as_bytes()).unwrap();
        });
        Issuer {
            link: format!(
                "http://127.0.0.1:{port}/remote/invite#abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNO_-"
            ),
            answer,
        }
    }

    fn accept(form: &mut Form, issuer: &Issuer, wake: &Sender<HostAction>) {
        form.flow.review(&issuer.link);
        form.act(Action::Accept, wake);
    }

    fn answer(
        issuer: &Issuer,
        character: char,
        woken: &async_channel::Receiver<HostAction>,
    ) -> Action {
        issuer.answer.send(character).unwrap();
        let Ok(HostAction::Invitation(action)) = woken.recv_blocking() else {
            panic!("the answer wakes the window");
        };
        action
    }

    fn shown(form: &mut Form, wake: &Sender<HostAction>) -> Option<String> {
        form.act(Action::Copy, wake)
    }

    #[test]
    fn a_late_answer_from_a_closed_attempt_never_replaces_the_current_key() {
        let key = ["BBBB"; 8].join("-");
        for current_first in [true, false] {
            let (wake, woken) = async_channel::unbounded();
            let (old, current) = (issuer(), issuer());
            let mut form = Form::default();
            accept(&mut form, &old, &wake);
            form.close();
            accept(&mut form, &current, &wake);
            let arrived = if current_first {
                let first = answer(&current, 'B', &woken);
                [first, answer(&old, 'A', &woken)]
            } else {
                let first = answer(&old, 'A', &woken);
                [first, answer(&current, 'B', &woken)]
            };
            for action in arrived {
                form.act(action, &wake);
            }
            assert_eq!(shown(&mut form, &wake).as_deref(), Some(key.as_str()));
        }
    }

    #[test]
    fn an_answer_after_close_is_not_kept() {
        let (wake, woken) = async_channel::unbounded();
        let issuer = issuer();
        let mut form = Form::default();
        accept(&mut form, &issuer, &wake);
        let slot = Arc::downgrade(form.slot.as_ref().unwrap());
        form.close();
        assert!(slot.upgrade().is_none());
        let arrived = answer(&issuer, 'A', &woken);
        form.act(arrived, &wake);
        assert!(matches!(form.flow.stage, Stage::Link));
        assert!(form.slot.is_none());
        assert_eq!(shown(&mut form, &wake), None);
    }
}
