use super::*;
use ycoding_client::meeting::Preview;

#[derive(PartialEq)]
struct Selection {
    generation: u64,
    connection: u64,
    directory: String,
    page: ReviewPage,
    segment: String,
    revision: u64,
    evidence: Option<String>,
    evidence_revision: Option<u64>,
    frame_id: Option<String>,
    source: Option<String>,
    track: Option<String>,
    range: (Option<u64>, Option<u64>),
    session: Option<String>,
    frame: bool,
}

impl Selection {
    fn matches(&self, state: &State, page: &ReviewPage) -> bool {
        let view = &state.meeting;
        let engineering = &view.engineering;
        let current = Some(self.connection);
        if state.connection.generation != self.generation
            || state.connection.revision() != current
            || view.connection != current
            || view.directory != self.directory
            || !engineering.enabled
            || engineering.revision != current
            || engineering.issue.is_some()
            || engineering.reload.is_some()
            || page != &self.page
            || page != &engineering.page
        {
            return false;
        }
        let Some(review) = engineering.review.as_deref() else {
            return false;
        };
        if review
            .check(page.meeting.as_deref(), page.finding.as_deref())
            .is_err()
            || single_card(review).and_then(|card| card.meeting.session_id.as_ref())
                != self.session.as_ref()
        {
            return false;
        }
        moment(review, &self.segment).is_ok_and(|m| {
            m.revision == self.revision
                && m.evidence_id == self.evidence
                && m.evidence_revision == self.evidence_revision
                && m.frame_id == self.frame_id
                && m.source_id == self.source
                && m.track == self.track
                && (m.segment.start_ms, m.segment.end_ms) == self.range
                && if self.frame {
                    m.can_frame()
                } else {
                    m.can_clip()
                }
        })
    }

    fn accepts(&self, preview: &Preview) -> bool {
        preview.segment_id == self.segment
            && preview.revision == self.revision
            && (1..=16_777_216).contains(&preview.bytes.len())
            && if self.frame {
                preview.mime == "image/png"
            } else {
                matches!(
                    preview.mime.as_str(),
                    "audio/wav" | "audio/wave" | "audio/x-wav" | "audio/vnd.wave"
                )
            }
    }
}

#[derive(Default)]
pub(super) struct Media {
    selection: Option<Selection>,
    bytes: Option<Arc<[u8]>>,
    decoding: Option<gpui::Task<()>>,
    image: Option<Arc<gpui::RenderImage>>,
    player: Option<appkit::audition::Player>,
}

impl Media {
    pub(super) fn select(
        &mut self,
        state: &State,
        page: &ReviewPage,
        moment: &Moment,
        frame: bool,
    ) {
        self.selection = Some(Selection {
            generation: state.connection.generation,
            connection: state.connection.revision().unwrap_or_default(),
            directory: state.meeting.directory.clone(),
            page: page.clone(),
            segment: moment.segment.id.clone(),
            revision: moment.revision,
            evidence: moment.evidence_id.clone(),
            evidence_revision: moment.evidence_revision,
            frame_id: moment.frame_id.clone(),
            source: moment.source_id.clone(),
            track: moment.track.clone(),
            range: (moment.segment.start_ms, moment.segment.end_ms),
            session: state
                .meeting
                .engineering
                .review
                .as_deref()
                .and_then(single_card)
                .and_then(|card| card.meeting.session_id.clone()),
            frame,
        });
    }

    pub(super) fn selected(&self) -> bool {
        self.selection.is_some()
    }

    pub(super) fn cancel(&mut self) {
        *self = Self::default();
    }

    pub(super) fn clear(&mut self, window: &mut Window, cx: &mut App) {
        if let Some(image) = self.image.take() {
            cx.drop_image(image, Some(window));
        }
        self.cancel();
    }

    pub(super) fn play(&mut self, engineering: &Engineering) -> Result<(), &'static str> {
        if self.player.take().is_some_and(|p| p.playing()) {
            return Ok(());
        }
        let preview = engineering.preview.as_ref().ok_or(CHANGED)?;
        if !self
            .selection
            .as_ref()
            .is_some_and(|s| !s.frame && s.accepts(preview))
            || !self
                .bytes
                .as_ref()
                .is_some_and(|bytes| Arc::ptr_eq(bytes, &preview.bytes))
        {
            return Err(CHANGED);
        }
        self.player = Some(
            appkit::audition::Player::play(&preview.bytes, 1., 1.)
                .map_err(|_| "Could not play this clip. Check the selected output device.")?,
        );
        Ok(())
    }

    pub(super) fn render(
        &self,
        segment: &str,
        view: &View,
        controls: &Controls<'_>,
        scope: &Arc<Scope>,
    ) -> Option<Div> {
        let selection = self.selection.as_ref().filter(|s| s.segment == segment)?;
        let p = controls.palette;
        let mut body = column()
            .flex_none()
            .w_full()
            .p_2()
            .bg(rgb(p.recess))
            .rounded(px(8.));
        let mut bar = row().child(controls.review_action(
            "dismiss-preview",
            "Close preview",
            Event::DismissPreview,
            true,
            scope,
        ));
        if self.bytes.is_none() || self.decoding.is_some() {
            body = body.child(caption("Checking private media…", p));
        } else if let Some(image) = self.image.clone() {
            body = body.child(
                div()
                    .id("meeting-engineering-frame")
                    .scene_probe("meeting-engineering-frame")
                    .role(Role::Image)
                    .aria_label("Verified private frame")
                    .child(
                        gpui::img(image)
                            .w_full()
                            .h(px(260.))
                            .object_fit(gpui::ObjectFit::Contain),
                    ),
            );
        } else if !selection.frame {
            let live = view.room.as_ref().is_some_and(|room| !room.terminal());
            body = body.child(idle::meeting_words(
                if live {
                    "Leave the room before playing this private clip."
                } else {
                    "Verified clip · plays on the selected speaker"
                }
                .into(),
            ));
            let playing = self.player.as_ref().is_some_and(|player| player.playing());
            bar = bar.child(controls.review_action(
                "play",
                if playing {
                    "Stop playback"
                } else {
                    "Play clip"
                },
                Event::Play,
                !live,
                scope,
            ));
        } else {
            body = body.child(idle::meeting_words(
                "The image could not be displayed. The text is still available.".into(),
            ));
        }
        Some(body.child(bar))
    }
}

impl Panel {
    pub(in crate::gpui_host::meeting) fn sync_preview(
        &mut self,
        state: &State,
        window: &mut Window,
        cx: &mut App,
    ) {
        let reader = &mut self.engineering;
        let media = &mut reader.media;
        let Some(selection) = media.selection.as_ref() else {
            return;
        };
        let view = &state.meeting;
        let engineering = &view.engineering;
        if !selection.matches(state, &reader.place.page)
            || reader.form.is_some()
            || self.directory.as_deref() != Some(view.directory.as_str())
        {
            media.clear(window, cx);
            return;
        }
        if view.room.as_ref().is_some_and(|room| !room.terminal()) {
            media.player = None;
        }
        let Some(preview) = engineering.preview.as_ref() else {
            if media.bytes.is_some()
                || (reader.sent.is_none()
                    && !matches!(engineering.pending.as_deref(), Some("frame" | "clip")))
            {
                media.clear(window, cx);
            }
            return;
        };
        if !selection.accepts(preview) {
            media.clear(window, cx);
            reader.notice = Some(CHANGED.into());
            return;
        }
        if media
            .bytes
            .as_ref()
            .is_some_and(|bytes| Arc::ptr_eq(bytes, &preview.bytes))
        {
            return;
        }
        if media.bytes.is_some() {
            media.clear(window, cx);
            return;
        }
        media.bytes = Some(preview.bytes.clone());
        if !selection.frame {
            return;
        }
        let Some(root) = window.window_handle().downcast::<Root>() else {
            return;
        };
        let bytes = preview.bytes.clone();
        let owner = Arc::downgrade(&bytes);
        let svg = cx.svg_renderer();
        let decoded = cx.background_executor().spawn(async move {
            gpui::Image::from_bytes(gpui::ImageFormat::Png, bytes.to_vec())
                .to_image_data(svg)
                .ok()
        });
        media.decoding = Some(cx.spawn(async move |cx| {
            let image = decoded.await;
            let _ = root.update(cx, |root, _, cx| {
                let Some(desktop) = &mut root.0 else {
                    return;
                };
                let Some(panel) = &mut desktop.meeting else {
                    return;
                };
                let reader = &mut panel.engineering;
                let media = &mut reader.media;
                if media
                    .bytes
                    .as_ref()
                    .is_some_and(|bytes| owner.ptr_eq(&Arc::downgrade(bytes)))
                    && media
                        .selection
                        .as_ref()
                        .is_some_and(|s| s.matches(&desktop.state, &reader.place.page))
                {
                    media.image = image;
                    media.decoding = None;
                    cx.notify();
                }
            });
        }));
    }
}

impl Desktop {
    pub(in crate::gpui_host) fn dismiss_meeting_preview(
        &mut self,
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Some(mut panel) = self.meeting.take() {
            self.start_preview_exit(&mut panel.engineering, None, window, cx);
            self.meeting = Some(panel);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_still_selected_revision_can_show_its_verified_frame() {
        let mut state = super::super::tests::connected();
        let review = Arc::make_mut(state.meeting.engineering.review.as_mut().unwrap());
        review.cards[0].meeting.session_id = Some("ses_original".into());
        let moment = &mut review.moments[0];
        moment.frame_id = Some("frame_1".into());
        moment.segment.source = Some("ocr".into());
        moment.evidence_revision = Some(3);
        let moment = moment.clone();
        let page = state.meeting.engineering.page.clone();
        let mut reader = Reader::default();
        reader.enter(page.clone(), None);
        assert!(
            matches!(reader.revise(&Event::Frame("s1".into()),&state.meeting,None,"",""), Ok(Command::Revise(body)) if body==json!({"action":"frame","meeting_id":"m1","segment_id":"s1","session_id":"ses_original","revision":"2","preview":true}))
        );
        assert!(
            reader
                .revise(&Event::Clip("s1".into()), &state.meeting, None, "", "")
                .is_err()
        );
        reader.media.select(&state, &page, &moment, true);
        let selection = reader.media.selection.as_ref().unwrap();
        let mut preview = Preview {
            segment_id: "s1".into(),
            revision: 2,
            mime: "image/png".into(),
            bytes: Arc::from([1u8]),
        };
        assert!(selection.accepts(&preview));
        preview.mime = "audio/wav".into();
        assert!(!selection.accepts(&preview));
        preview.mime = "image/png".into();
        preview.revision += 1;
        assert!(!selection.accepts(&preview));
        assert!(selection.matches(&state, &page));
        assert!(!selection.matches(&state, &ReviewPage::default()));
        for change in [
            |s: &mut State| s.meeting.connection = None,
            |s: &mut State| s.connection.generation += 1,
            |s: &mut State| s.meeting.directory = "/elsewhere".into(),
            |s: &mut State| s.meeting.engineering.issue = Some("Access revoked".into()),
            |s: &mut State| s.meeting.engineering.review = None,
            |s: &mut State| {
                Arc::make_mut(s.meeting.engineering.review.as_mut().unwrap()).moments[0].revision +=
                    1
            },
            |s: &mut State| {
                Arc::make_mut(s.meeting.engineering.review.as_mut().unwrap()).moments[0]
                    .evidence_revision = Some(4)
            },
            |s: &mut State| {
                Arc::make_mut(s.meeting.engineering.review.as_mut().unwrap()).moments[0].frame_id =
                    Some("frame_2".into())
            },
        ] {
            let mut different = state.clone();
            change(&mut different);
            assert!(!selection.matches(&different, &page));
        }
        assert!(reader.media.player.is_none());
        reader.media.cancel();
        assert!(!reader.media.selected());
    }
}
