use super::*;
use crate::ui::{Allow, AnswerValue, Decision, FieldKind, RequestKind, ReviewDecision, ReviewKind};

pub(super) struct RequestEditor {
    pub key: RequestKey,
    pub item: ui::PendingRequest,
    values: HashMap<usize, AnswerValue>,
    opener: Option<FocusHandle>,
    prior_pane: Pane,
    child_failure: Option<String>,
    inline_question: bool,
    pub(super) review_status: Option<String>,
    review_sent: bool,
    review_scope: Option<ReviewScope>,
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct ReviewScope {
    generation: u64,
    revision: u64,
    session: String,
    location: Option<String>,
}

pub(super) struct ReviewSubmission {
    scope: ReviewScope,
    key: RequestKey,
    in_flight: bool,
    status: String,
}

pub(super) fn review_scope(state: &State) -> Option<ReviewScope> {
    let session = state.chat.selected_session.as_ref()?;
    let row = state
        .chat
        .session
        .as_ref()
        .filter(|row| &row.id == session)?;
    Some(ReviewScope {
        generation: state.connection.generation,
        revision: state.connection.revision()?,
        session: session.clone(),
        location: row.directory.clone(),
    })
}

pub(super) struct ReviewDraft {
    editor: RequestEditor,
    fields: HashMap<String, Input>,
}

fn direct_chat_question(state: &State, item: &ui::PendingRequest) -> bool {
    state.page == Page::Chat
        && matches!(item.kind, RequestKind::Question(_))
        && state.chat.selected_session.as_ref() == Some(&item.owner_session_id)
        && state.chat.session.as_ref().map(|session| &session.id) == Some(&item.owner_session_id)
}

impl Desktop {
    pub(super) fn inline_question_open(&self) -> bool {
        self.pane == Pane::Transcript
            && self.request.as_ref().is_some_and(|editor| {
                editor.inline_question && direct_chat_question(&self.state, &editor.item)
            })
    }

    pub(super) fn open_request(&mut self, key: RequestKey, window: &mut Window, cx: &mut App) {
        if self.sent_requests.contains(&key) || self.sent_child_answers.contains(&key) {
            self.notice =
                Some("Decision submitted. Refresh requests if the result is not confirmed.".into());
            return;
        }
        let Some(item) = key.current(&self.state).cloned() else {
            return;
        };
        let scope = review_scope(&self.state);
        if matches!(item.kind, RequestKind::Review(_)) && scope.is_none() {
            return;
        }
        let child = matches!(item.kind, RequestKind::ChildQuestion { .. });
        let inline = self.pane == Pane::Transcript && direct_chat_question(&self.state, &item);
        if (inline || matches!(item.kind, RequestKind::Review(_)))
            && self.request.as_ref().is_some_and(|editor| {
                editor.key == key
                    && editor.item == item
                    && (!matches!(item.kind, RequestKind::Review(_))
                        || editor.review_scope == scope)
            })
        {
            return;
        }
        if child && view::child_answer_blocked(&self.state) {
            return;
        }
        if child
            && self
                .request
                .as_ref()
                .is_some_and(|editor| editor.key == key)
        {
            if let Some(input) = self.inputs.get("request-field-child") {
                window.focus(&input.focus_handle(cx), cx);
            }
            return;
        }
        if !child && self.inline_child_answer_open() {
            self.suspended_answer = self.request.take();
            self.suspended_answer_field = self.inputs.remove("request-field-child");
        }
        self.park_review();
        self.close_request();
        if matches!(item.kind, RequestKind::Review(_))
            && let Some(index) = self.review_drafts.iter().position(|draft| {
                draft.editor.key == key
                    && (draft.editor.item == item || draft.editor.review_sent)
                    && draft.editor.review_scope == scope
            })
        {
            let mut draft = self.review_drafts.remove(index);
            draft.editor.opener = window.focused(cx);
            self.inputs.extend(draft.fields);
            self.request = Some(draft.editor);
            window.focus(&self.focus, cx);
            return;
        }
        let prior_pane = self.pane;
        if !child && !inline && !matches!(item.kind, RequestKind::Review(_)) {
            self.pane = Pane::Requests;
        }
        self.find = false;
        let opener = window.focused(cx);
        let submission = self.review_submissions.iter().find(|submission| {
            matches!(item.kind, RequestKind::Review(_))
                && scope.as_ref() == Some(&submission.scope)
                && submission.key == key
        });
        self.request = Some(RequestEditor {
            key: key.clone(),
            item,
            values: HashMap::new(),
            opener,
            prior_pane,
            child_failure: None,
            inline_question: inline,
            review_status: submission.map(|submission| submission.status.clone()),
            review_sent: submission.is_some(),
            review_scope: scope,
        });
        if child {
            self.field(
                "request-field-child",
                "Enter answer",
                "",
                Some(Action::Form(key)),
                window,
                cx,
            );
            if let Some(input) = self.inputs.get("request-field-child") {
                window.focus(&input.focus_handle(cx), cx);
            }
        } else {
            window.focus(&self.focus, cx);
        }
    }

    pub(super) fn reconcile_reviews(&mut self) {
        let Some(scope) = review_scope(&self.state) else {
            return;
        };
        let Some(items) = view::visible(&self.state.chat.requests, Some(scope.revision)) else {
            return;
        };
        self.review_drafts.retain(|draft| {
            draft.editor.review_scope.as_ref() == Some(&scope)
                && items.iter().any(|item| {
                    item == &draft.editor.item
                        && RequestKey::new(scope.revision, item) == draft.editor.key
                })
        });
        self.review_submissions.retain(|submission| {
            submission.in_flight
                || submission.scope != scope
                || items
                    .iter()
                    .any(|item| RequestKey::new(scope.revision, item) == submission.key)
        });
    }

    pub(super) fn park_review(&mut self) {
        if !self
            .request
            .as_ref()
            .is_some_and(|editor| matches!(editor.item.kind, RequestKind::Review(_)))
        {
            return;
        }
        let editor = self.request.take().unwrap();
        if editor.review_scope != review_scope(&self.state)
            || view::visible(&self.state.chat.requests, self.state.connection.revision())
                .is_some_and(|items| {
                    !items.iter().any(|item| {
                        item == &editor.item
                            && RequestKey::new(editor.key.revision, item) == editor.key
                    })
                })
        {
            return;
        }
        let ids: Vec<_> = self
            .inputs
            .keys()
            .filter(|id| id.starts_with("request-field-"))
            .cloned()
            .collect();
        let fields = ids
            .into_iter()
            .filter_map(|id| self.inputs.remove(&id).map(|input| (id, input)))
            .collect();
        self.review_drafts.retain(|draft| {
            draft.editor.key != editor.key || draft.editor.review_scope != editor.review_scope
        });
        self.review_drafts.push(ReviewDraft { editor, fields });
    }

    pub(super) fn close_request(&mut self) {
        self.request = None;
        self.inputs
            .retain(|id, _| !id.starts_with("request-field-"));
    }

    pub(super) fn dismiss_request(&mut self, window: &mut Window, cx: &mut App) {
        let opener = self
            .request
            .as_mut()
            .and_then(|request| request.opener.take());
        self.park_review();
        self.close_request();
        if let Some(answer) = self.suspended_answer.take() {
            self.pane = answer.prior_pane;
            self.request = Some(answer);
            if let Some(input) = self.suspended_answer_field.take() {
                self.inputs.insert("request-field-child".into(), input);
            }
        }
        window.focus(opener.as_ref().unwrap_or(&self.focus), cx);
    }

    pub(super) fn answer(
        &mut self,
        key: RequestKey,
        decision: Decision,
        window: &mut Window,
        cx: &mut App,
    ) {
        if self.sent_requests.contains(&key)
            || self.sent_child_answers.contains(&key)
            || self
                .request
                .as_ref()
                .is_some_and(|request| request.key == key && request.review_sent)
        {
            return;
        }
        if !self.request.as_ref().is_some_and(|request| {
            request.key == key
                && key.current(&self.state) == Some(&request.item)
                && (!request.inline_question || direct_chat_question(&self.state, &request.item))
                && (!matches!(request.item.kind, RequestKind::Review(_))
                    || request.review_scope == review_scope(&self.state))
        }) {
            self.notice = Some("The request changed. Open it again before answering.".into());
            return;
        }
        let child = matches!(decision, Decision::ChildQuestion { .. });
        let review = matches!(decision, Decision::Review(_));
        if review
            && self
                .review_submissions
                .iter()
                .any(|submission| submission.in_flight)
        {
            self.notice = Some("Another review decision is still submitting.".into());
            return;
        }
        let Some(intent) = view::decide(&self.state, &key, decision) else {
            self.notice =
                Some("Check the answer fields or refresh this request before submitting.".into());
            return;
        };
        if self.write(intent) {
            if review {
                if let Some(editor) = &mut self.request {
                    editor.review_sent = true;
                    editor.review_status = Some("Submitting review decision…".into());
                    if let Some(scope) = &editor.review_scope {
                        self.review_submissions.push(ReviewSubmission {
                            scope: scope.clone(),
                            key,
                            in_flight: true,
                            status: "Submitting review decision…".into(),
                        });
                    }
                }
                return;
            }
            if child {
                self.sent_child_answers.push(key);
                if let Some(editor) = &mut self.request {
                    editor.child_failure = None;
                }
                return;
            }
            self.sent_requests.push(key);
            self.notice =
                Some("Decision submitted. Refresh requests if the result is not confirmed.".into());
            self.dismiss_request(window, cx);
        }
    }

    pub(super) fn settle_review_answer(&mut self, result: ui::ChildAnswerResult) {
        let Some(index) = self.review_submissions.iter().position(|submission| {
            submission.in_flight
                && submission.scope.revision == result.revision
                && submission.scope.session == result.selected_session_id
                && submission.key.owner_session_id == result.owner_session_id
                && submission.key.id == result.request_id
        }) else {
            return;
        };
        let scope = self.review_submissions[index].scope.clone();
        let not_sent = matches!(
            result.outcome,
            Err(crate::workspace::WorkspaceError::NotSent(_))
        );
        let status = match &result.outcome {
            Ok(()) => "Review decision accepted.".to_owned(),
            Err(error) => error.to_string(),
        };
        if not_sent {
            self.review_submissions.remove(index);
        } else {
            self.review_submissions[index].in_flight = false;
            self.review_submissions[index].status = status.clone();
        }
        let matches = |editor: &RequestEditor| {
            editor.review_sent
                && editor.key.revision == result.revision
                && editor.key.owner_session_id == result.owner_session_id
                && editor.key.id == result.request_id
                && editor.review_scope.as_ref() == Some(&scope)
        };
        let editor = self
            .request
            .as_mut()
            .filter(|editor| matches(editor))
            .or_else(|| {
                self.review_drafts
                    .iter_mut()
                    .map(|draft| &mut draft.editor)
                    .find(|editor| matches(editor))
            });
        if let Some(editor) = editor {
            if not_sent {
                editor.review_sent = false;
            }
            editor.review_status = Some(status);
        }
    }

    pub(super) fn focus_worker_answer(&mut self, window: &mut Window, cx: &mut App) {
        if self.state.page != ui::Page::Chat
            || self.pane != Pane::Transcript
            || self.request.is_some()
            || self.palette.is_open()
            || self.find
            || self.dialog
            || self.tools.is_some()
            || self.system.is_some()
            || view::child_answer_blocked(&self.state)
        {
            return;
        }
        let Some((revision, selected)) = self
            .state
            .connection
            .revision()
            .zip(self.state.chat.session.as_ref().map(|session| &session.id))
        else {
            return;
        };
        let Some(item) =
            view::visible(&self.state.chat.requests, Some(revision)).and_then(|items| {
                items.iter().find(|item| {
                    &item.owner_session_id == selected
                        && matches!(item.kind, RequestKind::ChildQuestion { .. })
                })
            })
        else {
            return;
        };
        let key = RequestKey::new(revision, item);
        if self.prompted_child_answer.as_ref() != Some(&key)
            && !self.sent_child_answers.contains(&key)
        {
            self.prompted_child_answer = Some(key.clone());
            self.open_request(key, window, cx);
        }
    }

    pub(super) fn inline_child_answer_open(&self) -> bool {
        self.request
            .as_ref()
            .is_some_and(|editor| matches!(editor.item.kind, RequestKind::ChildQuestion { .. }))
    }

    pub(super) fn settle_child_answer(
        &mut self,
        result: ui::ChildAnswerResult,
        window: &mut Window,
        cx: &mut App,
    ) {
        let key = RequestKey {
            revision: result.revision,
            owner_session_id: result.owner_session_id,
            id: result.request_id,
        };
        if !self.sent_child_answers.contains(&key) {
            return;
        }
        if matches!(
            result.outcome,
            Err(crate::workspace::WorkspaceError::NotSent(_))
        ) {
            self.sent_child_answers
                .retain(|candidate| candidate != &key);
        }
        if self
            .request
            .as_ref()
            .is_some_and(|editor| editor.key == key)
        {
            match result.outcome {
                Ok(()) => {
                    self.notice = Some("Answer accepted".into());
                    self.dismiss_request(window, cx);
                }
                Err(error) => {
                    if let Some(editor) = &mut self.request {
                        editor.child_failure = Some(error.to_string());
                    }
                }
            }
        } else if let Some(editor) = self
            .suspended_answer
            .as_mut()
            .filter(|editor| editor.key == key)
        {
            match result.outcome {
                Ok(()) => {
                    self.suspended_answer = None;
                    self.suspended_answer_field = None;
                }
                Err(error) => editor.child_failure = Some(error.to_string()),
            }
        }
    }

    pub(super) fn inline_child_answer(&mut self, window: &mut Window, cx: &mut App) -> Option<Div> {
        let editor = self
            .request
            .as_ref()
            .filter(|editor| matches!(editor.item.kind, RequestKind::ChildQuestion { .. }))?;
        let key = editor.key.clone();
        let stale = key.current(&self.state) != Some(&editor.item);
        let blocked = view::child_answer_blocked(&self.state);
        let refreshing = matches!(self.state.chat.requests, Read::Loading);
        let sent = self.sent_child_answers.contains(&key);
        let failure = editor.child_failure.clone();
        let question = editor.item.clone();
        let field = self.field(
            "request-field-child",
            "Enter answer",
            "",
            Some(Action::Form(key.clone())),
            window,
            cx,
        );
        if let Some(input) = self.inputs.get("request-field-child") {
            input.set_editable(!sent && (!blocked || refreshing));
        }
        let mut panel = column()
            .flex_none()
            .child(gpui_view::ChildQuestion {
                row: question,
                editing: true,
            })
            .child(field)
            .child(self.button("cancel-child-answer", "Cancel", None, Action::CloseRequest));
        if let Some(failure) = failure {
            panel = panel.child(failure);
        } else if sent {
            panel = panel.child("Sending answer…");
        } else if refreshing {
            panel = panel.child("Refreshing question…");
        } else if blocked && !stale {
            panel = panel.child("Resolve the pending review before answering.");
        } else if stale {
            panel = panel.child("The question changed. Your draft is still here.");
        }
        if !sent && !blocked && !stale {
            panel = panel.child(self.button(
                "send-child-answer",
                "Send answer",
                None,
                Action::Form(key),
            ));
        }
        Some(panel)
    }

    pub(super) fn request_choice(&mut self, index: usize, choice: String, multiple: bool) {
        if let Some(editor) = &mut self.request {
            if multiple {
                let value = editor
                    .values
                    .entry(index)
                    .or_insert_with(|| AnswerValue::Choices(Vec::new()));
                if let AnswerValue::Choices(values) = value {
                    if let Some(index) = values.iter().position(|value| value == &choice) {
                        values.remove(index);
                    } else {
                        values.push(choice);
                    }
                }
            } else if editor.values.get(&index) == Some(&AnswerValue::Text(choice.clone())) {
                editor.values.remove(&index);
            } else {
                editor.values.insert(index, AnswerValue::Text(choice));
            }
        }
    }

    pub(super) fn request_value(&mut self, index: usize, value: AnswerValue) {
        if let Some(editor) = &mut self.request {
            if editor.values.get(&index) == Some(&value) {
                editor.values.remove(&index);
            } else {
                editor.values.insert(index, value);
            }
        }
    }

    fn read_choices(
        &self,
        index: usize,
        options: &[ui::Choice],
        multiple: bool,
        custom: bool,
    ) -> Result<Option<AnswerValue>, ()> {
        let selected = self
            .request
            .as_ref()
            .and_then(|request| request.values.get(&index));
        let extra = custom
            .then(|| self.field_text(&format!("request-field-{index}")))
            .filter(|text| !text.is_empty());
        if multiple {
            let mut values = match selected {
                Some(AnswerValue::Choices(choices)) => options
                    .iter()
                    .filter(|option| choices.contains(&option.value))
                    .map(|option| option.value.clone())
                    .collect::<Vec<_>>(),
                _ => Vec::new(),
            };
            values.extend(extra);
            Ok((!values.is_empty()).then_some(AnswerValue::Choices(values)))
        } else {
            match (selected, extra) {
                (Some(_), Some(_)) => Err(()),
                (Some(value), _) => Ok(Some(value.clone())),
                (None, text) => Ok(text.map(AnswerValue::Text)),
            }
        }
    }

    fn form_answers(&self, fields: &[ui::FormField]) -> ui::FormAnswer {
        let mut answers = ui::FormAnswer::new();
        for (index, field) in fields.iter().enumerate() {
            let value = match &field.kind {
                FieldKind::Text | FieldKind::Number { .. } => {
                    let text = self.field_text(&format!("request-field-{index}"));
                    if text.is_empty() {
                        None
                    } else if matches!(field.kind, FieldKind::Number { .. }) {
                        Some(AnswerValue::Number(text.trim().parse().unwrap_or(f64::NAN)))
                    } else {
                        Some(AnswerValue::Text(text))
                    }
                }
                FieldKind::Boolean | FieldKind::External => self
                    .request
                    .as_ref()
                    .and_then(|request| request.values.get(&index).cloned()),
                FieldKind::Choice {
                    options,
                    multiple,
                    custom,
                } => self
                    .read_choices(index, options, *multiple, *custom)
                    .unwrap_or(Some(AnswerValue::Number(f64::NAN))),
            };
            if let Some(value) = value {
                answers.insert(field.key.clone(), value);
            }
        }
        answers
    }

    fn request_decision(&self, kind: &RequestKind) -> Result<Decision, ()> {
        use RequestKind as K;
        use ReviewKind as R;
        match kind {
            K::Form(fields) => Ok(Decision::Form(self.form_answers(fields))),
            K::Review(R::Form(fields)) => Ok(Decision::Review(ReviewDecision::Form(
                self.form_answers(fields),
            ))),
            K::Question(questions) | K::Review(R::Question(questions)) => {
                let answers = questions
                    .iter()
                    .enumerate()
                    .map(|(index, q)| {
                        match self.read_choices(index, &q.choices, q.multiple, q.custom)? {
                            Some(AnswerValue::Text(text)) => Ok(vec![text]),
                            Some(AnswerValue::Choices(values)) => Ok(values),
                            _ => Err(()),
                        }
                    })
                    .collect::<Result<Vec<_>, ()>>()?;
                Ok(if matches!(kind, K::Review(_)) {
                    Decision::Review(ReviewDecision::Question(answers))
                } else {
                    Decision::Question(answers)
                })
            }
            K::ChildQuestion { parent_id } => {
                let text = self.field_text("request-field-child");
                if text.trim().is_empty() {
                    Err(())
                } else {
                    Ok(Decision::ChildQuestion {
                        parent_id: parent_id.clone(),
                        text,
                    })
                }
            }
            K::Review(R::SubagentQuestion) => {
                let answer = self.field_text("request-field-0");
                if answer.trim().is_empty() {
                    Err(())
                } else {
                    Ok(Decision::Review(ReviewDecision::SubagentQuestion(answer)))
                }
            }
            _ => Err(()),
        }
    }

    pub(super) fn submit_form(&mut self, key: RequestKey, window: &mut Window, cx: &mut App) {
        if self
            .inputs
            .iter()
            .any(|(id, input)| id.starts_with("request-field-") && input.is_composing())
        {
            return;
        }
        match self
            .request
            .as_ref()
            .filter(|editor| editor.key == key)
            .ok_or(())
            .and_then(|editor| self.request_decision(&editor.item.kind))
        {
            Ok(decision) => self.answer(key, decision, window, cx),
            Err(()) => {
                self.notice = Some("Select or enter valid answers before submitting.".into())
            }
        }
    }

    fn choice_fields(
        &mut self,
        index: usize,
        label: &str,
        options: &[ui::Choice],
        modes: (bool, bool),
        window: &mut Window,
        cx: &mut App,
    ) -> Div {
        let mut panel = column();
        let (multiple, custom) = modes;
        let inline = self.inline_question_open();
        let selected = self
            .request
            .as_ref()
            .and_then(|request| request.values.get(&index));
        for (option, choice) in options.iter().enumerate() {
            let pressed = match selected {
                Some(AnswerValue::Choices(values)) => values.contains(&choice.value),
                Some(AnswerValue::Text(value)) => value == &choice.value,
                _ => false,
            };
            let id = format!("request-choice-{index}-{option}");
            let choice_label = view::safe_text(&choice.label);
            let label = format!("{label}: {choice_label}");
            let action = Action::RequestChoice(index, choice.value.clone(), multiple);
            let button = if inline {
                let sender = self.sender.clone();
                gpui_view::action_button_with_body(
                    id,
                    choice_label,
                    label,
                    Some(pressed),
                    Rc::new(move || {
                        let _ = sender.send(action.clone());
                    }),
                )
            } else {
                self.button(id, label, Some(pressed), action)
            };
            panel = panel.child(button);
        }
        if custom {
            panel = panel
                .child(if inline {
                    "Write your own answer"
                } else {
                    "Other answer"
                })
                .child(self.field(
                    &format!("request-field-{index}"),
                    &format!("Other answer for {label}"),
                    "",
                    None,
                    window,
                    cx,
                ));
        }
        panel
    }

    pub(super) fn request_panel(&mut self, window: &mut Window, cx: &mut App) -> Div {
        use RequestKind as K;
        use ReviewKind as R;
        let Some(editor) = &self.request else {
            return div();
        };
        let (key, item) = (editor.key.clone(), editor.item.clone());
        let inline = self.inline_question_open();
        if inline && let K::Question(questions) = &item.kind {
            let dark = matches!(
                window.appearance(),
                WindowAppearance::Dark | WindowAppearance::VibrantDark
            );
            let palette = presentation::shell_palette(self.appearance.theme, dark);
            let mut card = column()
                .p_3()
                .bg(rgb(palette.raised))
                .border_1()
                .border_color(rgb(palette.subtle))
                .rounded(px(8.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(title("Question"))
                        .child(self.button(
                            "close-request",
                            "Close question",
                            None,
                            Action::CloseRequest,
                        )),
                );
            if key.current(&self.state) != Some(&item) {
                return card.child("Refreshing request…");
            }
            for (index, question) in questions.iter().enumerate() {
                let prompt = view::safe_text(&question.title);
                card = card.child(title(&prompt)).child(self.choice_fields(
                    index,
                    &prompt,
                    &question.choices,
                    (question.multiple, question.custom),
                    window,
                    cx,
                ));
            }
            let mut actions = div().flex().justify_end().gap_2().child(self.button(
                "skip-question",
                "Skip question",
                None,
                Action::Answer(key.clone(), Decision::RejectQuestion),
            ));
            actions = if self.request_decision(&item.kind).is_ok() {
                actions.child(self.button("submit-answers", "Send answer", None, Action::Form(key)))
            } else {
                actions.child(disabled("Send answer"))
            };
            return card.child(actions);
        }
        let mut panel = column()
            .child(title(&gpui_view::request_label(&item)))
            .child(view::display(&item.details))
            .child(self.button(
                "close-request",
                "Back to pending requests",
                None,
                Action::CloseRequest,
            ));
        if let Some(status) = &editor.review_status {
            panel = panel.child(view::safe_text(status));
            if editor.review_sent {
                return panel;
            }
        }
        if key.current(&self.state) != Some(&item) {
            return panel.child("Refreshing request…");
        }
        if matches!(&item.kind, K::Guardrail { .. })
            && self.state.chat.selected_session.as_deref() == Some(item.owner_session_id.as_str())
        {
            for (label, action) in [
                ("Cancel guardrail request", ui::GuardrailRecovery::Cancel),
                (
                    "Retry presenting guardrail request",
                    ui::GuardrailRecovery::Retry,
                ),
            ] {
                panel = panel.child(self.button(
                    label,
                    label,
                    None,
                    Action::Recover(key.clone(), action),
                ));
            }
        }
        let review = matches!(&item.kind, K::Review(_));
        let mut decisions = Vec::new();
        match &item.kind {
            K::Permission { allow_always }
            | K::Guardrail { allow_always }
            | K::Review(R::Permission { allow_always } | R::Guardrail { allow_always }) => {
                for (label, reply) in [
                    ("Approve once", Allow::Once),
                    ("Always approve", Allow::Always),
                    ("Reject request", Allow::Reject),
                ] {
                    if reply == Allow::Always && !allow_always {
                        continue;
                    }
                    let decision = match &item.kind {
                        K::Permission { .. } => Decision::Permission {
                            reply,
                            message: None,
                        },
                        K::Guardrail { .. } => Decision::Guardrail(reply),
                        K::Review(R::Permission { .. }) => {
                            Decision::Review(ReviewDecision::Permission(reply))
                        }
                        _ => Decision::Review(ReviewDecision::Guardrail(reply)),
                    };
                    decisions.push((label, decision));
                }
            }
            K::Form(fields) | K::Review(R::Form(fields)) => {
                for (index, field) in fields.iter().enumerate() {
                    let label = view::safe_text(&field.title);
                    panel = panel.child(title(&label));
                    if let Some(description) = &field.description {
                        panel = panel.child(view::safe_text(description));
                    }
                    if !field.when.is_empty() {
                        panel = panel.child("This field applies only when the preceding answers match its conditions.");
                    }
                    match &field.kind {
                        FieldKind::Text | FieldKind::Number { .. } => {
                            panel = panel.child(self.field(
                                &format!("request-field-{index}"),
                                &label,
                                "",
                                None,
                                window,
                                cx,
                            ))
                        }
                        FieldKind::Choice {
                            options,
                            multiple,
                            custom,
                        } => {
                            panel = panel.child(self.choice_fields(
                                index,
                                &label,
                                options,
                                (*multiple, *custom),
                                window,
                                cx,
                            ));
                        }
                        FieldKind::Boolean | FieldKind::External => {
                            let options: &[(&str, bool)] = if field.kind == FieldKind::Boolean {
                                &[("Yes", true), ("No", false)]
                            } else {
                                &[("I completed the external step", true)]
                            };
                            for (name, value) in options {
                                let value = AnswerValue::Boolean(*value);
                                let pressed = self
                                    .request
                                    .as_ref()
                                    .and_then(|editor| editor.values.get(&index))
                                    == Some(&value);
                                panel = panel.child(self.button(
                                    format!("request-value-{index}-{name}"),
                                    format!("{label}: {name}"),
                                    Some(pressed),
                                    Action::RequestValue(index, value),
                                ));
                            }
                        }
                    }
                }
                panel = panel.child(self.button(
                    "submit-form",
                    "Submit form",
                    None,
                    Action::Form(key.clone()),
                ));
                decisions.push(if review {
                    (
                        "Dismiss review",
                        Decision::Review(ReviewDecision::DismissQuestion),
                    )
                } else {
                    ("Cancel form", Decision::CancelForm)
                });
            }
            K::Question(questions) | K::Review(R::Question(questions)) => {
                for (index, q) in questions.iter().enumerate() {
                    let label = view::safe_text(&q.title);
                    panel = panel.child(title(&label)).child(self.choice_fields(
                        index,
                        &label,
                        &q.choices,
                        (q.multiple, q.custom),
                        window,
                        cx,
                    ));
                }
                panel = panel.child(self.button(
                    "submit-answers",
                    "Submit answers",
                    None,
                    Action::Form(key.clone()),
                ));
                decisions.push(if review {
                    (
                        "Dismiss review",
                        Decision::Review(ReviewDecision::DismissQuestion),
                    )
                } else {
                    ("Reject question", Decision::RejectQuestion)
                });
            }
            K::ChildQuestion { .. } => {}
            K::Review(R::SubagentQuestion) => {
                panel = panel
                    .child(self.field(
                        "request-field-0",
                        "Answer to the child Session",
                        "",
                        None,
                        window,
                        cx,
                    ))
                    .child(self.button(
                        "submit-child-answer",
                        "Send answer",
                        None,
                        Action::Form(key.clone()),
                    ));
                decisions.push((
                    "Dismiss review",
                    Decision::Review(ReviewDecision::DismissSubagentQuestion),
                ));
            }
            K::Review(R::Recovery) => decisions.extend([
                (
                    "Continue Session recovery",
                    Decision::Review(ReviewDecision::ContinueRecovery),
                ),
                (
                    "Stop Session recovery",
                    Decision::Review(ReviewDecision::StopRecovery),
                ),
            ]),
        }
        for (label, decision) in decisions {
            panel =
                panel.child(self.button(label, label, None, Action::Answer(key.clone(), decision)));
        }
        panel
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inline_structured_question_uses_the_open_chat_owner_and_current_request() {
        let mut state = State {
            page: Page::Chat,
            ..State::default()
        };
        state.connection.phase = ui::ConnectionPhase::Ready {
            revision: 7,
            version: "test".into(),
            pid: 1,
        };
        state.chat.selected_session = Some("ses_current".into());
        state.chat.session = Some(ui::SessionRow {
            id: "ses_current".into(),
            title: "Current Session".into(),
            directory: None,
            parent_id: None,
            origin: None,
            activity: 0,
            archived: false,
            pinned: false,
            ordinary: true,
            status_known: true,
            running: false,
            waiting: true,
        });
        let item = ui::PendingRequest {
            id: "request-1".into(),
            owner_session_id: "ses_current".into(),
            title: "Question".into(),
            details: ui::DisplayValue::Text("Which option?".into()),
            kind: RequestKind::Question(vec![ui::Question {
                title: "Which option?".into(),
                choices: vec![],
                multiple: false,
                custom: true,
            }]),
        };
        state.chat.requests = Read::Ready(ui::AtRevision {
            revision: 7,
            value: vec![item.clone()],
        });
        let key = RequestKey::new(7, &item);

        assert!(direct_chat_question(&state, &item));
        assert!(view::decide(&state, &key, Decision::RejectQuestion).is_some());
        assert!(
            view::decide(
                &state,
                &key,
                Decision::Question(vec![vec!["Custom".into()]])
            )
            .is_some()
        );

        state.chat.selected_session = Some("ses_other".into());
        assert!(!direct_chat_question(&state, &item));
        state.chat.selected_session = Some("ses_current".into());
        state.chat.requests = Read::Loading;
        assert!(view::decide(&state, &key, Decision::RejectQuestion).is_none());
    }
}
