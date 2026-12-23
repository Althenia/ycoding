use super::*;

#[derive(Default)]
pub(super) struct Output {
    process: Option<ui::TeamShell>,
    started: Option<f64>,
    revision: Option<u64>,
    buffer: team::ShellOutputBuffer,
    scroll: ScrollHandle,
    response: Option<Read<team::ShellOutputPage>>,
    timer: Option<gpui::Task<()>>,
    error: Option<String>,
    due: bool,
}

impl Output {
    pub(super) fn sync(
        &mut self,
        shell: Option<&ui::TeamShell>,
        state: &ui::State,
        revision: Option<u64>,
        send: &Rc<dyn Fn(Intent)>,
        cx: &mut gpui::Context<Selection>,
    ) -> bool {
        let Some(shell) = shell else {
            *self = Self::default();
            return true;
        };
        let record = team::shell_record_for(shell_records_for(state), &shell.id);
        let started = record.map(|r| r.started_at);
        if record.is_some_and(|r| {
            r.owner_id != shell.owner_session_id || r.pid != shell.pid || r.status != shell.status
        }) || self.process.as_ref().is_some_and(|old| {
            old.id == shell.id
                && (old.owner_session_id != shell.owner_session_id
                    || old.pid != shell.pid
                    || old.directory != shell.directory
                    || self
                        .started
                        .zip(started)
                        .is_some_and(|(old, new)| old != new)
                    || (!team::is_shell_running(&old.status)
                        && team::is_shell_running(&shell.status)))
        }) {
            *self = Self::default();
            return false;
        }
        let response = state
            .team_shell_output
            .as_ref()
            .filter(|(id, _)| id == &shell.id)
            .map(|(_, read)| read);
        if self.process.as_ref().is_none_or(|old| old.id != shell.id) {
            *self = Self::default();
            self.buffer.reset(&shell.id);
        }
        let ended = self.process.as_ref().is_some_and(|old| {
            team::is_shell_running(&old.status) && !team::is_shell_running(&shell.status)
        });
        self.process = Some(shell.clone());
        self.started = started.or(self.started);
        let reconnect = self.revision != revision;
        self.revision = revision;
        let Some(revision) = revision else {
            self.timer = None;
            return true;
        };
        if reconnect {
            self.response = response.cloned();
            self.due = true;
        }
        if response != self.response.as_ref() {
            self.response = response.cloned();
            self.timer = None;
            self.error = None;
            match response {
                Some(Read::Ready(page)) => {
                    let cursor = self.buffer.cursor;
                    let at_bottom = self.scroll.max_offset().y + self.scroll.offset().y <= px(1.);
                    let stalled = page.cursor == cursor && page.size > cursor;
                    let changed = !stalled && self.buffer.merge_page(&shell.id, page);
                    if stalled
                        || !changed && (page.cursor != cursor || page.size < self.buffer.size)
                    {
                        self.error = Some(
                            "Output changed unexpectedly. Retry from the last confirmed byte."
                                .into(),
                        );
                    } else if changed {
                        self.due = page.cursor > cursor && page.cursor < page.size;
                        if at_bottom {
                            self.scroll.scroll_to_bottom();
                        }
                    }
                }
                Some(Read::Failed(error)) => self.error = Some(safe_text(error)),
                Some(Read::Loading) => self.due = false,
                _ => self.due = true,
            }
        }
        if ended || self.due {
            self.timer = None;
            self.due = false;
            self.error = None;
            send(Intent::LoadTeamShellOutput {
                revision,
                owner_id: shell.owner_session_id.clone(),
                shell_id: shell.id.clone(),
                cursor: self.buffer.cursor,
                limit: team::SHELL_OUTPUT_PAGE_LIMIT,
            });
        }
        if team::is_shell_running(&shell.status)
            && self.timer.is_none()
            && self.error.is_none()
            && matches!(response, Some(Read::Ready(_)))
        {
            self.timer = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let _ = this.update(cx, |selection, cx| {
                    selection.output.due = true;
                    cx.notify();
                });
            }));
        }
        true
    }

    pub(super) fn pane(&self, selection: &Entity<Selection>, palette: ShellPalette) -> Div {
        let buffer = &self.buffer;
        let mut row = div()
            .flex()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap_1()
            .child(desk::stat_label("Output", palette));
        if self.error.is_some() && self.revision.is_some() {
            let select = selection.clone();
            row = row.child(desk::pill_with_context(
                format!("team-shell-output-load-{}", buffer.shell_id),
                "Retry output",
                Tone::Quiet,
                tokens::CONTROL_DENSE,
                palette,
                Rc::new(move |cx| {
                    select.update(cx, |s, cx| {
                        s.output.due = true;
                        cx.notify();
                    });
                }),
            ));
        }
        if buffer.initialized && !buffer.text.is_empty() {
            let scroll = self.scroll.clone();
            let select = selection.clone();
            row = row.child(desk::pill_with_context(
                format!("team-shell-output-latest-{}", buffer.shell_id),
                "Jump to latest",
                Tone::Quiet,
                tokens::CONTROL_DENSE,
                palette,
                Rc::new(move |cx| {
                    scroll.scroll_to_bottom();
                    select.update(cx, |_, cx| cx.notify());
                }),
            ));
        }
        let mut pane = div().flex().flex_col().gap_1().min_w_0().child(row);
        if let Some(error) = &self.error {
            pane = pane.child(
                div()
                    .id("team-shell-output-error")
                    .debug_selector(|| "team-shell-output-error".into())
                    .role(Role::Alert)
                    .aria_label(error.clone())
                    .text_size(px(tokens::BODY.size))
                    .text_color(rgb(palette.danger_ink))
                    .child(error.clone()),
            );
        }
        if buffer.dropped_prefix || buffer.truncated {
            pane = pane.child(line("Earlier output trimmed.", false, palette));
        }
        if !buffer.initialized && self.error.is_some() {
            return pane;
        }
        let text = if !buffer.initialized {
            if self.revision.is_some() {
                "Loading output…".into()
            } else {
                "Output unavailable while reconnecting.".into()
            }
        } else if buffer.text.is_empty() {
            "No output reported.".into()
        } else {
            safe_text(&buffer.text)
        };
        pane.child(
            div()
                .id("team-shell-output-pane")
                .debug_selector(|| "team-shell-output-pane".into())
                .min_w_0()
                .h(px(164.))
                .flex_none()
                .p_3()
                .rounded(px(tokens::RADIUS_CARD))
                .border_1()
                .border_color(rgb(palette.divider))
                .bg(rgb(palette.recess))
                .font_family(MONO)
                .text_size(px(tokens::LABEL.size))
                .line_height(px(18.))
                .text_color(rgb(palette.ink))
                .track_scroll(&self.scroll)
                .overflow_scroll()
                .child(
                    div()
                        .id("team-shell-output-text")
                        .role(Role::Label)
                        .aria_label(text.clone())
                        .child(text),
                )
                .child(
                    div()
                        .debug_selector(|| "team-shell-output-tail".into())
                        .h(px(1.)),
                ),
        )
    }
}
