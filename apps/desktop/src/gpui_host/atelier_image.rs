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

pub(super) struct Thumbnail {
    marker: String,
    bytes: Option<Arc<[u8]>>,
    source: gpui::ImageSource,
    label: String,
}

fn local_image(value: &str, directory: &str) -> Option<PathBuf> {
    let raw = value.trim_matches(['\'', '"']);
    let path = if raw.starts_with("file://") {
        url::Url::parse(raw).ok()?.to_file_path().ok()?
    } else if let Some(rest) = raw.strip_prefix("~/") {
        std::env::home_dir()?.join(rest)
    } else {
        if raw.contains("://") {
            return None;
        }
        PathBuf::from(directory).join(raw.replace("\\ ", " "))
    };
    let extension = path.extension()?.to_str()?.to_ascii_lowercase();
    (path.is_absolute() && matches!(extension.as_str(), "png" | "jpg" | "jpeg" | "webp" | "gif"))
        .then_some(path)
}

impl Desktop {
    pub(super) fn sync_thumbnails(&mut self, cx: &mut App) {
        let mut old = std::mem::take(&mut self.thumbnails);
        for image in self.draft.images() {
            let thumbnail = old
                .iter()
                .position(|entry| {
                    entry.marker == image.marker
                        && entry
                            .bytes
                            .as_ref()
                            .is_some_and(|b| Arc::ptr_eq(b, &image.png))
                })
                .map(|index| old.swap_remove(index))
                .unwrap_or_else(|| Thumbnail {
                    marker: image.marker.clone(),
                    bytes: Some(image.png.clone()),
                    label: image.marker.clone(),
                    source: Arc::new(gpui::Image::from_bytes(
                        ImageFormat::Png,
                        image.png.to_vec(),
                    ))
                    .into(),
                });
            self.thumbnails.push(thumbnail);
        }
        let text = self.draft.text();
        let directory = self.mention_directory().to_owned();
        let picked = self.draft.picks().iter().filter_map(|pick| match pick {
            slash::MentionPick::File { display, uri } => Some((display.as_str(), uri.as_str())),
            _ => None,
        });
        let compact = self
            .draft
            .pastes()
            .iter()
            .filter(|paste| !paste.text.contains('\n'))
            .map(|paste| (paste.label.as_str(), paste.text.trim()));
        let paths = text
            .lines()
            .map(str::trim)
            .flat_map(|line| {
                let words = line.split_whitespace();
                let whole = line.starts_with(['/', '\'', '"', '~'])
                    && !words.clone().skip(1).any(|word| {
                        word.starts_with(['/', '~', '\'', '"']) || word.starts_with("file://")
                    })
                    && local_image(line, &directory).is_some();
                whole.then_some(line).into_iter().chain(
                    words
                        .filter(move |word| !whole && !word.starts_with('@') && word.contains('.')),
                )
            })
            .map(|word| (word, word));
        for (marker, file) in picked.chain(compact).chain(paths) {
            if self.thumbnails.len() >= 20 {
                break;
            }
            if self.thumbnails.iter().any(|image| image.marker == marker) {
                continue;
            }
            let Some(path) = local_image(file, &directory) else {
                continue;
            };
            let label = path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned();
            let source = gpui::ImageSource::from(path);
            old.retain(|entry| entry.marker != marker || entry.bytes.is_some());
            self.thumbnails.push(Thumbnail {
                marker: marker.into(),
                bytes: None,
                source,
                label,
            });
        }
        for entry in old {
            entry.source.remove_asset(cx);
        }
    }

    pub(super) fn image_tray(
        &self,
        palette: presentation::ShellPalette,
    ) -> impl IntoElement + use<> {
        div()
            .id("draft-images")
            .flex()
            .gap_2()
            .w_full()
            .overflow_x_scroll()
            .children(self.thumbnails.iter().enumerate().map(|(index, image)| {
                let label = view::safe_text(&image.label);
                div()
                    .relative()
                    .flex_none()
                    .size(px(56.))
                    .scene_probe(&format!("draft-image-{index}"))
                    .rounded(px(6.))
                    .bg(rgb(palette.recess))
                    .child(
                        div()
                            .id(format!("preview-{index}"))
                            .size_full()
                            .role(Role::Image)
                            .aria_label(label.clone())
                            .child(
                                img(image.source.clone())
                                    .rounded(px(6.))
                                    .size_full()
                                    .object_fit(ObjectFit::Cover)
                                    .with_fallback(|| {
                                        div()
                                            .size_full()
                                            .text_size(px(11.))
                                            .child("No preview")
                                            .into_any_element()
                                    }),
                            ),
                    )
                    .child(
                        self.button(
                            format!("remove-image-{index}"),
                            "×",
                            None,
                            Action::RemoveImage(image.marker.clone()),
                        )
                        .aria_label(format!("Remove {label}"))
                        .absolute()
                        .top_0()
                        .right_0()
                        .size(px(20.))
                        .p_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded_full()
                        .bg(rgb(palette.sheet))
                        .text_color(rgb(palette.ink))
                        .hover(move |el| el.bg(rgb(palette.hover))),
                    )
            }))
    }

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
    fn local_image_paths_accept_finder_urls_and_ignore_network_and_text_files() {
        for path in [
            "file:///tmp/pasted%20shot.PNG",
            "'/tmp/pasted shot.PNG'",
            "pasted shot.PNG",
            r"/tmp/pasted\ shot.PNG",
        ] {
            assert_eq!(
                local_image(path, "/tmp").unwrap(),
                PathBuf::from("/tmp/pasted shot.PNG")
            );
        }
        for value in [
            "https://example.org/shot.png",
            "file://example.org/shot.png",
            "path.md",
        ] {
            assert!(local_image(value, "/tmp").is_none());
        }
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
