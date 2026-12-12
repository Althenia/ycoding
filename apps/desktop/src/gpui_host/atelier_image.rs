use std::cell::RefCell;

use gpui::{AnyElement, ImageFormat, ObjectFit, Stateful, img};

use super::*;
use crate::{
    atelier::{Attachment, Unit},
    presentation,
    ui::{ImagePreview, ImageStatus, previewable_image},
};

const FRAME_HEIGHT: f32 = 172.;
const RATIO: f32 = 16. / 9.;

thread_local! {
    static DECODED: RefCell<Option<(String, Arc<gpui::Image>)>> = const { RefCell::new(None) };
}

pub(super) fn candidate(unit: &Unit) -> Option<&Attachment> {
    unit.attachments
        .iter()
        .find(|attachment| previewable_image(&attachment.mime, attachment.bytes))
}

pub(super) struct Target<'a> {
    pub attachment: &'a Attachment,
    pub revision: u64,
    pub session_id: &'a str,
    pub preview: Option<&'a ImagePreview>,
}

pub(super) fn target<'a>(state: &'a State, unit: &'a Unit) -> Option<Target<'a>> {
    let attachment = candidate(unit)?;
    let session_id = state.chat.selected_session.as_deref()?;
    let Read::Ready(messages) = &state.chat.transcript else {
        return None;
    };
    let revision = state
        .connection
        .revision()
        .filter(|revision| *revision == messages.revision)?;
    let preview = state.chat.image_preview.as_ref().filter(|preview| {
        preview.session_id == session_id
            && preview.message_id == unit.id
            && preview.digest == attachment.digest
    });
    Some(Target {
        attachment,
        revision,
        session_id,
        preview,
    })
}

fn format(mime: &str) -> Option<ImageFormat> {
    match mime {
        "image/png" => Some(ImageFormat::Png),
        "image/jpeg" => Some(ImageFormat::Jpeg),
        _ => None,
    }
}

fn decoded(cx: &mut App, digest: &str, mime: &str, bytes: &[u8]) -> Option<Arc<gpui::Image>> {
    DECODED.with(|cache| {
        let mut cache = cache.borrow_mut();
        if let Some((key, image)) = cache.as_ref()
            && key == digest
        {
            return Some(image.clone());
        }
        let image = Arc::new(gpui::Image::from_bytes(format(mime)?, bytes.to_vec()));
        if let Some((_, previous)) = cache.replace((digest.to_owned(), image.clone())) {
            previous.remove_asset(cx);
        }
        Some(image)
    })
}

impl Desktop {
    pub(super) fn atelier_image(
        &mut self,
        state: &State,
        unit: &Unit,
        cx: &mut App,
    ) -> Option<AnyElement> {
        let target = target(state, unit)?;
        let dark = matches!(
            cx.window_appearance(),
            WindowAppearance::Dark | WindowAppearance::VibrantDark
        );
        let palette = presentation::shell_palette(self.appearance.theme, dark);
        let name = view::safe_text(&target.attachment.name);
        let intent = Intent::PreviewImage {
            revision: target.revision,
            session_id: target.session_id.to_owned(),
            message_id: unit.id.clone(),
            digest: target.attachment.digest.clone(),
        };
        let frame = div()
            .id("atelier-image")
            .scene_probe("atelier-image")
            .w_full()
            .max_h(px(FRAME_HEIGHT))
            .relative()
            .aspect_ratio(RATIO)
            .rounded(px(8.))
            .bg(rgb(palette.hover))
            .overflow_hidden();
        let note = |frame: Stateful<Div>, text: String| {
            frame
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_1()
                .px_3()
                .text_center()
                .text_size(px(12.))
                .text_color(rgb(palette.secondary_ink))
                .child(text)
        };
        let status = match target.preview.map(|preview| &preview.status) {
            None => {
                let _ = self.application.submit(intent.clone());
                None
            }
            Some(status) => Some(status),
        };
        Some(match status {
            None | Some(ImageStatus::Loading) => note(frame, format!("Loading image {name}"))
                .role(Role::Image)
                .aria_label(format!("Loading image {name}"))
                .into_any_element(),
            Some(ImageStatus::Failed(_)) => {
                let application = self.application.clone();
                note(frame, "Image unavailable".into())
                    .role(Role::Group)
                    .aria_label(format!("Image unavailable: {name}"))
                    .child(
                        gpui_view::action_button(
                            "atelier-image-retry".into(),
                            format!("Retry {name}"),
                            format!("Retry {name}"),
                            None,
                            Rc::new(move || {
                                let _ = application.submit(intent.clone());
                            }),
                        )
                        .min_h(px(44.))
                        .flex()
                        .items_center()
                        .px_2()
                        .text_color(rgb(palette.accent_graphic)),
                    )
                    .into_any_element()
            }
            Some(ImageStatus::Ready { mime, bytes }) => {
                let image = decoded(cx, &target.attachment.digest, mime, bytes)?;
                let unavailable = format!("Image unavailable: {name}");
                frame
                    .role(Role::Image)
                    .aria_label(format!("Image: {name}"))
                    .child(
                        img(image)
                            .absolute()
                            .inset_0()
                            .size_full()
                            .rounded(px(8.))
                            .object_fit(ObjectFit::Cover)
                            .with_fallback(move || {
                                div()
                                    .size_full()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .px_3()
                                    .py_2()
                                    .text_size(px(12.))
                                    .child(unavailable.clone())
                                    .into_any_element()
                            }),
                    )
                    .into_any_element()
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::{AtRevision, Message, MessagePart};

    fn attachment(name: &str, mime: &str, digest: &str, bytes: u64) -> Attachment {
        Attachment {
            name: name.into(),
            mime: mime.into(),
            digest: digest.into(),
            bytes,
        }
    }

    fn unit(attachments: Vec<Attachment>) -> Unit {
        crate::atelier::units(
            &[Message {
                id: "msg_prompt".into(),
                created: 1,
                streaming: false,
                author: "You".into(),
                text: "Look".into(),
                from_user: true,
                delivery: crate::ui::DeliveryStatus::Read,
                parts: attachments
                    .into_iter()
                    .map(|a| MessagePart::Attachment {
                        name: a.name,
                        mime: a.mime,
                        digest: a.digest,
                        bytes: a.bytes,
                    })
                    .collect(),
            }],
            false,
        )
        .remove(0)
    }

    fn state(transcript_revision: u64, connection_revision: u64) -> State {
        let mut state = State::default();
        state.connection.phase = crate::ui::ConnectionPhase::Ready {
            revision: connection_revision,
            version: "test".into(),
            pid: 1,
        };
        state.chat.selected_session = Some("ses_a".into());
        state.chat.transcript = Read::Ready(AtRevision {
            revision: transcript_revision,
            value: Vec::new(),
        });
        state
    }

    #[test]
    fn only_the_first_bounded_image_is_previewed() {
        let unit = unit(vec![
            attachment("notes.txt", "text/plain", &"a".repeat(64), 4),
            attachment(
                "huge.png",
                "image/png",
                &"b".repeat(64),
                8 * 1024 * 1024 + 1,
            ),
            attachment("svg.svg", "image/svg+xml", &"c".repeat(64), 4),
            attachment("shot.png", "image/png", &"d".repeat(64), 4),
            attachment("other.png", "image/png", &"e".repeat(64), 4),
        ]);
        assert_eq!(candidate(&unit).map(|a| a.name.as_str()), Some("shot.png"));
        assert!(
            candidate(&self::unit(vec![attachment(
                "x.txt",
                "text/plain",
                &"a".repeat(64),
                4
            )]))
            .is_none()
        );
    }

    #[test]
    fn a_preview_needs_a_current_selected_session_and_matching_revision() {
        let unit = unit(vec![attachment(
            "shot.png",
            "image/png",
            &"d".repeat(64),
            4,
        )]);
        assert_eq!(target(&state(3, 3), &unit).map(|t| t.revision), Some(3));
        assert!(target(&state(3, 4), &unit).is_none());
        let mut closed = state(3, 3);
        closed.chat.selected_session = None;
        assert!(target(&closed, &unit).is_none());
        let mut unread = state(3, 3);
        unread.chat.transcript = Read::Unavailable;
        assert!(target(&unread, &unit).is_none());
    }

    #[test]
    fn only_the_preview_for_this_message_and_digest_is_adopted() {
        let unit = unit(vec![attachment(
            "shot.png",
            "image/png",
            &"d".repeat(64),
            4,
        )]);
        let mut state = state(3, 3);
        let preview = |session: &str, message: &str, digest: &str| ImagePreview {
            session_id: session.into(),
            message_id: message.into(),
            digest: digest.into(),
            status: ImageStatus::Loading,
        };
        for other in [
            preview("ses_b", "msg_prompt", &"d".repeat(64)),
            preview("ses_a", "msg_other", &"d".repeat(64)),
            preview("ses_a", "msg_prompt", &"e".repeat(64)),
        ] {
            state.chat.image_preview = Some(other);
            assert!(target(&state, &unit).unwrap().preview.is_none());
        }
        state.chat.image_preview = Some(preview("ses_a", "msg_prompt", &"d".repeat(64)));
        assert!(target(&state, &unit).unwrap().preview.is_some());
    }

    #[test]
    fn mime_types_map_to_the_decoders_the_controller_admits() {
        for mime in ["image/png", "image/jpeg"] {
            assert!(format(mime).is_some() && previewable_image(mime, 1));
        }
        for mime in ["image/gif", "image/webp", "image/svg+xml"] {
            assert!(format(mime).is_none() && !previewable_image(mime, 1));
        }
    }
}
