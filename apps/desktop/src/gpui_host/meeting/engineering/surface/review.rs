use super::*;
use layout::Rows;
use ycoding_client::meeting::Citation;

struct ReviewUi<'a> {
    state: &'a State,
    reader: &'a Reader,
    controls: Controls<'a>,
    scope: Arc<Scope>,
    write: bool,
}

impl ReviewUi<'_> {
    fn action(&self, id: &str, text: &str, event: Event, enabled: bool) -> Stateful<Div> {
        self.controls
            .review_action(id, text, event, enabled, &self.scope)
    }

    fn header(&self, review: Option<&Review>, narrow: bool) -> Div {
        let p = self.controls.palette;
        let view = &self.state.meeting;
        let card = review.and_then(single_card);
        let read = can_refresh(self.state, self.reader);
        let title = card
            .map(|card| card.meeting.title.as_str())
            .filter(|title| !title.is_empty())
            .unwrap_or("Engineering review");
        let context = card.map_or_else(
            || project(review, view),
            |card| format!("{} · {}", project(review, view), card.detail()),
        );
        let live = view.room.as_ref().is_some_and(|room| {
            !room.terminal() && room.meeting_id == self.reader.place.page.meeting
        });
        let mut actions = row()
            .gap(px(if narrow { 1. } else { 4. }))
            .child(self.action(
                "back",
                if self.reader.place.page.finding.is_some() {
                    "All moments"
                } else {
                    "Back"
                },
                Event::Back,
                true,
            ))
            .child(self.action("refresh", "Refresh", Event::Refresh, read));
        if card.is_some() {
            actions = actions.child(self.action("rename", "Rename", Event::Rename, self.write));
            if !live && !card.is_some_and(Card::can_stop_passive) {
                actions = actions.child(
                    self.action("delete", "Delete meeting", Event::Delete, self.write)
                        .text_color(rgb(p.danger_ink)),
                );
            }
        }
        let title = column()
            .gap_1()
            .child(heading(title, p))
            .child(meta(format!("Private · {context}"), p));
        let mut header = column()
            .flex_none()
            .gap_1()
            .px_2()
            .pb_2()
            .border_b_1()
            .border_color(rgb(p.divider));
        if narrow {
            header = header.child(actions).child(title);
        } else {
            header = header.child(
                row()
                    .gap_2()
                    .justify_between()
                    .child(div().flex_1().min_w_0().child(title))
                    .child(actions),
            );
        }
        let mut status = div()
            .flex()
            .flex_none()
            .items_center()
            .gap_2()
            .h(gpui::rems(if narrow { 42. / 16. } else { 2. }));
        if let Some(message) = feedback(self.reader, self.state, p) {
            let scroll = self.reader.feedback.clone();
            status = status.child(
                div()
                    .id("meeting-engineering-feedback")
                    .flex_1()
                    .min_w_0()
                    .max_h_full()
                    .overflow_y_scroll()
                    .track_scroll(&scroll)
                    .focusable()
                    .tab_stop(true)
                    .focus_visible(move |style| style.shadow(shell::glow(p)))
                    .on_key_down(move |event, window, cx| {
                        if event.keystroke.modifiers.modified() {
                            return;
                        }
                        let bottom = -scroll.max_offset().y;
                        let line = window.rem_size() * (21. / 16.);
                        let y = match event.keystroke.key.as_str() {
                            "up" => scroll.offset().y + line,
                            "down" => scroll.offset().y - line,
                            "home" => px(0.),
                            "end" => bottom,
                            _ => return,
                        };
                        scroll.set_offset(gpui::point(px(0.), y.clamp(bottom, px(0.))));
                        window.refresh();
                        cx.stop_propagation();
                    })
                    .child(message),
            );
        }
        if let Some(review) = review
            && (analyzing(review) || view.engineering.pending.as_deref() == Some("analyze"))
        {
            status = status.child(self.action(
                "cancel-analysis",
                "Cancel analysis",
                Event::CancelAnalysis,
                view.engineering.pending.as_deref() == Some("analyze") || self.write,
            ));
        }
        header.child(status)
    }

    fn analysis(&self, review: &Review, question: Div, paths: Div, wide: bool) -> Div {
        let p = self.controls.palette;
        let can_analyze = self.write && !analyzing(review);
        let submit = self.controls.primary_review(
            "analyze",
            "Analyze",
            Event::Analyze,
            can_analyze,
            &self.scope,
        );
        let inputs = if wide {
            div()
                .flex()
                .min_w_0()
                .w_full()
                .items_end()
                .gap_3()
                .child(div().flex_1().min_w_0().child(question))
                .child(div().flex_1().min_w_0().child(paths))
                .child(submit)
        } else {
            column()
                .gap_2()
                .child(question)
                .child(paths)
                .child(submit.w_full())
        };
        let mut body = column().gap_2().child(inputs);
        let mut details = row().gap_2();
        if let Some(state) = &review.state {
            details = details.child(meta(format!("Analysis · {state}"), p));
        }
        if review.analysis_session.is_some() {
            details = details.child(self.action(
                "open-analysis",
                "Open analysis Session",
                Event::OpenAnalysis,
                self.write,
            ));
        }
        body = body.child(details);
        if let Some(issue) = &review.issue {
            body = body.child(warning(issue, p));
        }
        if let Some(card) = single_card(review)
            && let Some(issue) = &card.issue
        {
            body = body.child(warning(issue, p));
        }
        body
    }

    fn findings(&self, review: &Review) -> Rows {
        let p = self.controls.palette;
        let mut rows = Rows::new();
        let page = &self.reader.place.page;
        let selected = focused(page, review);
        if let Some(summary) = review.summary.as_deref().filter(|s| !s.trim().is_empty()) {
            rows.push("summary", words(summary, p));
        }
        if review.conclusions.is_empty() {
            let message = if review.moments.iter().any(|moment| moment.finalised) {
                "No findings yet. Ask a private question or analyze the available evidence."
            } else {
                "No finalized evidence reported yet. Refresh to check capture or open another meeting."
            };
            rows.push("no-findings", words(message, p));
        }
        for (index, item) in review.conclusions.iter().enumerate() {
            let active = selected.is_some();
            let title = view::safe_text(&item.finding.text);
            let label = view::safe_text(&item.label());
            let mut body = column()
                .w_full()
                .gap_1()
                .child(meta(&label, p))
                .child(words(&title, p));
            if let Some(reason) = &item.stale_reason {
                body = body.child(warning(reason, p));
            }
            let key = format!("finding:{}", item.finding.id);
            let name = format!("meeting-engineering-finding-{index}");
            if active {
                rows.push(
                    key,
                    div()
                        .id(name.clone())
                        .scene_probe(&name)
                        .bg(rgb(p.sheet))
                        .border_l_4()
                        .border_color(rgb(p.accent_graphic))
                        .rounded(px(6.))
                        .p_3()
                        .child(body),
                );
                rows.push("scope", self.follow_through(item, review));
            } else {
                let tx = self.controls.tx.clone();
                let event = Action::ScopedEngineering(
                    Event::Finding(item.finding.id.clone()),
                    self.scope.clone(),
                );
                let button = gpui_view::action_button_with_body(
                    name,
                    body,
                    format!("{label}: {title}. Show cited evidence"),
                    None,
                    Rc::new(move || {
                        let _ = tx.try_send(HostAction::Meeting(event.clone()));
                    }),
                );
                rows.push(
                    key,
                    button
                        .w_full()
                        .min_w_0()
                        .p_3()
                        .border_t_1()
                        .border_color(rgb(p.divider))
                        .hover(move |style| style.bg(rgb(p.hover))),
                );
            }
        }
        rows
    }

    fn follow_through(&self, item: &Conclusion, review: &Review) -> Div {
        let p = self.controls.palette;
        let mut body = column()
            .gap_2()
            .child(meta(format!("Finding revision · {}", item.revision), p));
        if source_changed(item, review) {
            body = body.child(warning(
                "A cited source changed or could not be inspected. Analyze the current revision before handing off work.",
                p,
            ));
        }
        if let Some(acceptance) = &item.acceptance {
            body = body
                .child(words("Acceptance", p).font_weight(FontWeight::SEMIBOLD))
                .child(words(acceptance, p));
        } else {
            body = body.child(meta(
                "No acceptance criteria reported. A work draft needs testable criteria.",
                p,
            ));
        }
        let mut actions = row().gap_2();
        let previous = item.previous_work();
        if previous {
            body = body.child(meta(
                "Previous work covers earlier evidence, not this revision.",
                p,
            ));
        } else if let Some(state) = &item.work_state {
            body = body.child(meta(format!("Work · {state}"), p));
        }
        if item.work_session.is_some() {
            let label = if previous {
                "Open previous work"
            } else {
                "Open work Session"
            };
            actions = actions.child(
                self.action(
                    "open-work",
                    label,
                    Event::OpenWork,
                    self.write && item.work_state.as_deref() != Some("unavailable"),
                )
                .scene_probe(&format!("meeting-engineering-open-work={label}")),
            );
        }
        let draft = if previous {
            "Draft new task"
        } else {
            "Draft task"
        };
        for (id, label, event) in [
            ("reject", "Reject", Event::Reject),
            ("confirm", "Confirm", Event::Confirm),
            ("draft", draft, Event::Draft),
            ("implement", "Start implementation", Event::Implement),
        ] {
            let action = event.finding_action().unwrap();
            if !item.permits(action) {
                continue;
            }
            let enabled = self.write && permits(&self.reader.place.page, review, action);
            actions = actions.child(if id == "reject" {
                self.action(id, label, event, enabled)
            } else {
                self.controls
                    .primary_review(id, label, event, enabled, &self.scope)
            });
        }
        body = body.child(actions);
        if previous {
            return body;
        }
        if let Some(diff) = &item.diff {
            body = body
                .child(words("Reported changes", p).font_weight(FontWeight::SEMIBOLD))
                .child(code(diff, p));
        }
        if let Some(result) = &item.verification {
            body = body
                .child(words("Verification", p).font_weight(FontWeight::SEMIBOLD))
                .child(code(result, p));
        }
        if item.work_session.is_some() && item.verification.is_none() {
            body = body.child(meta("No verification result reported.", p));
        }
        body
    }

    fn evidence(&self, review: &Review, filter: Div, query: &str) -> Rows {
        let p = self.controls.palette;
        let mut rows = Rows::new();
        let selected = focused(&self.reader.place.page, review);
        let caption = if selected.is_some() {
            "Cited moments"
        } else {
            "Meeting evidence"
        };
        rows.push(
            "evidence",
            column().gap_2().child(heading(caption, p)).child(filter),
        );
        let citations = selected.map_or(&review.sources, |item| &item.citations);
        let mut inspected = review
            .sources
            .iter()
            .filter(|source| !citations.contains(source))
            .collect::<Vec<_>>();
        for (index, citation) in citations.iter().enumerate() {
            let comparison = inspected
                .iter()
                .position(|source| {
                    !citation.id.is_empty()
                        && source.id == citation.id
                        && source.revision != citation.revision
                })
                .map(|i| inspected.remove(i));
            rows.push(
                format!("citation:{index}:{}", citation.id),
                citation_row(index, citation, comparison, p),
            );
        }
        let mut shown = 0;
        for (index, m) in review.moments.iter().enumerate() {
            if !query.is_empty()
                && ![
                    Some(m.segment.text.as_str()),
                    m.original(),
                    m.segment.translated_text.as_deref(),
                    m.speaker.as_deref(),
                    m.track.as_deref(),
                ]
                .into_iter()
                .flatten()
                .any(|text| text.to_lowercase().contains(query))
            {
                continue;
            }
            let cited =
                selected.is_some_and(|item| item.finding.segment_ids.contains(&m.segment.id));
            let name = format!("meeting-engineering-moment-{index}");
            let mut body = column()
                .id(name.clone())
                .scene_probe(&name)
                .gap_2()
                .p_2()
                .border_t_1()
                .border_color(rgb(p.divider))
                .when(cited, |body| {
                    body.border_l_2()
                        .border_color(rgb(p.accent_line))
                        .bg(rgb(p.sheet))
                })
                .child(meta(m.detail(), p))
                .child(words(&m.segment.text, p));
            if let Some(original) = m.original() {
                body = body.child(meta("Original", p)).child(words(original, p));
            }
            if let Some(translated) = m
                .segment
                .translated_text
                .as_deref()
                .filter(|s| *s != m.segment.text)
            {
                body = body
                    .child(meta("Translation", p))
                    .child(words(translated, p));
            }
            let mut provenance = Vec::new();
            if let Some(source) = &m.source_id {
                provenance.push(format!("Source {source}"));
            }
            if let Some(revision) = m.evidence_revision {
                provenance.push(format!("Evidence r{revision}"));
            }
            if let Some(frame) = &m.frame_id {
                provenance.push(format!("Frame {frame}"));
            }
            if !provenance.is_empty() {
                body = body.child(meta(provenance.join(" · "), p));
            }
            if m.finalised {
                let mut actions = row().child(self.action(
                    &format!("correct-{index}"),
                    "Correct",
                    Event::Correct(m.segment.id.clone()),
                    self.write,
                ));
                if m.can_frame() {
                    actions = actions.child(self.action(
                        &format!("frame-{index}"),
                        "View frame",
                        Event::Frame(m.segment.id.clone()),
                        self.write,
                    ));
                }
                if m.can_clip() {
                    actions = actions.child(self.action(
                        &format!("clip-{index}"),
                        "Get clip",
                        Event::Clip(m.segment.id.clone()),
                        self.write,
                    ));
                }
                body = body.child(actions);
            }
            body = body.children(self.reader.media.render(
                &m.segment.id,
                &self.state.meeting,
                &self.controls,
                &self.scope,
            ));
            rows.push(format!("moment:{}", m.segment.id), body);
            shown += 1;
        }
        if shown == 0 {
            rows.push(
                "no-moments",
                words(
                    if !query.is_empty() {
                        "No matching moments on this page."
                    } else {
                        "No moments available on this page."
                    },
                    p,
                ),
            );
        }
        if !inspected.is_empty() {
            rows.push("inspected", heading("Other inspected sources", p));
            for (index, source) in inspected.into_iter().enumerate() {
                rows.push(
                    format!("inspected:{index}:{}", source.id),
                    citation_row(citations.len() + index, source, None, p),
                );
            }
        }
        if review.cursor.is_some() {
            rows.push(
                "next",
                self.action("next", "Next moments", Event::Next, can_read(self.state)),
            );
        }
        rows
    }
}

fn code(text: &str, p: ShellPalette) -> Div {
    shell::mono()
        .min_w_0()
        .w_full()
        .flex_none()
        .whitespace_normal()
        .bg(rgb(p.recess))
        .p_2()
        .rounded(px(6.))
        .child(
            words(text, p)
                .w_full()
                .text_size(gpui::rems(13. / 16.))
                .line_height(gpui::rems(19. / 16.)),
        )
}

fn citation_row(
    index: usize,
    citation: &Citation,
    comparison: Option<&Citation>,
    p: ShellPalette,
) -> Stateful<Div> {
    let id = format!("meeting-engineering-citation-{index}");
    let mut body = column()
        .id(id.clone())
        .scene_probe(&id)
        .gap_2()
        .border_t_1()
        .border_color(rgb(p.divider))
        .p_2()
        .child(words(citation.label(), p).font_weight(FontWeight::SEMIBOLD));
    if !citation.id.is_empty() {
        body = body.child(meta(format!("Source · {}", citation.id), p));
    }
    if let Some(excerpt) = &citation.excerpt {
        body = body.child(code(excerpt, p));
    }
    if let Some(issue) = &citation.issue {
        body = body.child(warning(issue, p));
    }
    if let Some(source) = comparison {
        body = body.child(warning(
            format!("Inspected revision · {}", source.label()),
            p,
        ));
        if let Some(excerpt) = &source.excerpt {
            body = body.child(code(excerpt, p));
        }
        if let Some(issue) = &source.issue {
            body = body.child(warning(issue, p));
        }
    }
    body
}

impl Desktop {
    pub(super) fn review_engineering(
        &mut self,
        panel: &mut Panel,
        state: &State,
        window: &mut Window,
        cx: &mut App,
        p: ShellPalette,
    ) -> AnyElement {
        let width = f32::from(window.viewport_size().width);
        let inset = if width < 640. {
            8.
        } else {
            (width * 0.045).min(64.)
        };
        let available = width - 2. * inset;
        let narrow = layout::stacked(available);
        let reader = &panel.engineering;
        let view = &state.meeting;
        let page = reader.read(&view.engineering);
        let sender = self.sender.clone();
        let ui = ReviewUi {
            state,
            reader,
            controls: Controls {
                tx: &sender,
                palette: p,
            },
            scope: Scope::capture(reader, state),
            write: can_write(state, reader),
        };
        let mut surface = column()
            .id("meeting-engineering-review")
            .scene_probe("meeting-engineering-review")
            .role(Role::Group)
            .aria_label("Private engineering review")
            .w_full()
            .flex_1()
            .min_h_0()
            .px(px(inset))
            .py(px(if narrow { 8. } else { 16. }))
            .gap_2()
            .child(ui.header(page, narrow));
        let Some(review) = page else {
            let empty = if view.engineering.issue.is_some() {
                "The selected evidence could not be loaded. Refresh or go back to the meeting list."
            } else if view.connection.is_none() {
                "Waiting for a connection."
            } else {
                "Loading engineering review…"
            };
            return surface.child(words(empty, p)).into_any_element();
        };
        let card = single_card(review).unwrap();
        let mut left = ui.findings(review);
        if card.can_stop_passive() {
            let label = if card.meeting.status == "recording" {
                "Stop and save"
            } else {
                "Recover recording"
            };
            let bar = column()
                .child(words(
                    format!("Passive recording · {}", card.meeting.status),
                    p,
                ))
                .child(ui.action("stop-passive", label, Event::StopPassive, ui.write));
            left.0
                .insert(0, ("recording".into(), bar.into_any_element()));
        } else {
            let question = self.meeting_field(QUESTION, "Ask privately", "", p, window, cx);
            let paths =
                self.meeting_field(PATHS, "Project files · one per line", "", p, window, cx);
            let analysis = ui.analysis(review, question, paths, !narrow);
            if narrow || window.viewport_size().height < px(590.) {
                left.0
                    .insert(0, ("analysis".into(), analysis.into_any_element()));
            } else {
                surface = surface.child(analysis.px_2());
            }
        }
        let filter = self.meeting_field(FILTER, "Search this page of evidence", "", p, window, cx);
        let query = self.field_text(FILTER).trim().to_lowercase();
        let right = ui.evidence(review, filter, &query);
        surface
            .child(layout::panes(panel, left, right, available, window, cx, p))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gpui_host::meeting::engineering::tests::connected;
    use crate::gpui_view::spoken_log;

    #[test]
    fn a_focused_finding_keeps_other_inspected_sources_and_the_reported_patch_readable() {
        let mut state = connected();
        let page = &mut state.meeting.engineering;
        page.page.finding = Some("f1".into());
        let review = Arc::make_mut(page.review.as_mut().unwrap());
        let item = &mut review.conclusions[0];
        let cited = item.citations[0].clone();
        let patch = "src/event.rs\n-    required: true,\n+    required: false,";
        item.diff = Some(patch.into());
        item.verification = Some("Shell exit 1".into());
        review.sources = vec![
            cited.clone(),
            Citation {
                id: "test".into(),
                path: "tests/event.rs".into(),
                first_line: 17,
                last_line: 22,
                revision: "f0e1d2c3".into(),
                excerpt: Some("assert!(event.is_ok());".into()),
                issue: None,
            },
            Citation {
                revision: "def".into(),
                issue: Some("Revision unavailable".into()),
                excerpt: None,
                ..cited
            },
        ];
        let mut reader = Reader::default();
        reader.enter(page.page.clone(), None);
        let review = reader.read(&state.meeting.engineering).unwrap();
        let (tx, rx) = async_channel::unbounded();
        let ui = ReviewUi {
            state: &state,
            reader: &reader,
            scope: Scope::capture(&reader, &state),
            controls: Controls {
                tx: &tx,
                palette: presentation::shell_palette("dark", true),
            },
            write: false,
        };
        spoken_log::take();
        let _left = ui.findings(review);
        let _right = ui.evidence(review, div(), "");
        let names = spoken_log::names();
        for expected in [
            "api.json:3–4 · abc",
            "tests/event.rs:17–22 · f0e1d2c3",
            "assert!(event.is_ok());",
            "api.json:3–4 · def",
            "Revision unavailable",
            patch,
            "Shell exit 1",
        ] {
            assert_eq!(
                names.iter().filter(|s| s.contains(expected)).count(),
                1,
                "{expected}"
            );
        }
        assert!(rx.is_empty());
    }

    #[gpui::test]
    fn primary_controls_stay_clickable_around_a_wrapped_patch(cx: &mut gpui::TestAppContext) {
        struct Actions(Sender<HostAction>);
        impl Render for Actions {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let p = presentation::shell_palette("light", false);
                gpui_view::begin_frame(p, false);
                let controls = Controls {
                    tx: &self.0,
                    palette: p,
                };
                let scope = Scope::capture(&Reader::default(), &connected());
                let patch = concat!(
                    "tests/optional_date.rs\n",
                    "-    assert!(read_event(without_date, compatibility_options).is_err());\n",
                    "+    assert!(read_event(without_date, compatibility_options).is_ok());",
                );
                div().size_full().child(
                    column()
                        .w(px(308.))
                        .child(controls.accent_button(
                            "home-start",
                            "Start recording",
                            Action::StartRecording,
                            true,
                        ))
                        .child(code(patch, p).id("patch").debug_selector(|| "patch".into()))
                        .child(
                            row()
                                .gap_2()
                                .child(controls.primary_review(
                                    "analyze",
                                    "Analyze",
                                    Event::Analyze,
                                    false,
                                    &scope,
                                ))
                                .child(controls.primary_review(
                                    "implement",
                                    "Start implementation",
                                    Event::Implement,
                                    true,
                                    &scope,
                                )),
                        ),
                )
            }
        }
        let (tx, rx) = async_channel::unbounded();
        let (_, cx) = cx.add_window_view(move |_, _| Actions(tx));
        cx.run_until_parked();
        let patch = cx.debug_bounds("patch").unwrap();
        assert!(patch.size.height >= px(5. * 19.));
        let start = cx.debug_bounds("meeting-home-start").unwrap();
        assert!(start.bottom() <= patch.top());
        let analyze = cx.debug_bounds("meeting-engineering-analyze").unwrap();
        let implement = cx.debug_bounds("meeting-engineering-implement").unwrap();
        for button in [analyze, implement] {
            assert!(patch.bottom() <= button.top());
            assert!(button.left() >= patch.left() && button.right() <= patch.right());
        }
        for id in [
            "meeting-home-start",
            "meeting-engineering-analyze",
            "meeting-engineering-implement",
        ] {
            let before = cx.debug_bounds(id).unwrap();
            cx.simulate_mouse_move(before.center(), None, gpui::Modifiers::none());
            cx.run_until_parked();
            assert_eq!(cx.debug_bounds(id), Some(before));
        }
        cx.simulate_click(analyze.center(), gpui::Modifiers::none());
        assert!(rx.is_empty());
        cx.simulate_click(implement.center(), gpui::Modifiers::none());
        assert!(matches!(
            rx.try_recv(),
            Ok(HostAction::Meeting(Action::ScopedEngineering(
                Event::Implement,
                _
            )))
        ));
        assert!(rx.is_empty());
    }
}
