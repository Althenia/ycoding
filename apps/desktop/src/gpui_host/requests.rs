use super::*;
use crate::palette::Answer;
use crate::ui::{Allow, AnswerValue, Decision, FieldKind, RequestKind, ReviewDecision, ReviewKind};

pub(super) struct RequestEditor {
    pub key: RequestKey,
    pub item: ui::PendingRequest,
    values: HashMap<usize, AnswerValue>,
    pub(super) typed: HashMap<String, String>,
    opener: Option<FocusHandle>,
    prior_pane: Pane,
    child_failure: Option<String>,
    inline_question: bool,
    pub(super) docked: bool,
    field_index: usize,
    pub(super) review_status: Option<String>,
    review_sent: bool,
    inspector: bool,
    review_scope: Option<ReviewScope>,
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct ReviewScope {
    generation: u64,
    revision: u64,
    session: String,
    location: Option<String>,
}

impl RequestEditor {
    fn answer_failed(&mut self, error: &crate::workspace::WorkspaceError) {
        if matches!(self.item.kind, RequestKind::ChildQuestion { .. }) {
            self.child_failure = Some(error.to_string());
        } else {
            self.review_status = Some(error.to_string());
            self.review_sent = !error.never_applied();
        }
    }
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

type AnswerParts = (HashMap<usize, AnswerValue>, HashMap<String, String>);

#[derive(Default)]
pub(super) struct KeptAnswers(Vec<KeptAnswer>);

struct KeptAnswer {
    session: Option<String>,
    item: ui::PendingRequest,
    values: HashMap<usize, AnswerValue>,
    typed: HashMap<String, String>,
    sent: bool,
}

impl KeptAnswers {
    fn keep(
        &mut self,
        state: &State,
        item: &ui::PendingRequest,
        values: &HashMap<usize, AnswerValue>,
        typed: &HashMap<String, String>,
    ) {
        self.0.retain(|kept| {
            kept.item.owner_session_id != item.owner_session_id || kept.item.id != item.id
        });
        if values.is_empty() && typed.is_empty() {
            return;
        }
        self.0.push(KeptAnswer {
            session: state.chat.selected_session.clone(),
            item: item.clone(),
            values: values.clone(),
            typed: typed.clone(),
            sent: false,
        });
    }

    fn restore(&self, item: &ui::PendingRequest) -> AnswerParts {
        self.0
            .iter()
            .find(|kept| !kept.sent && kept.item == *item)
            .map(|kept| (kept.values.clone(), kept.typed.clone()))
            .unwrap_or_default()
    }

    fn mark_sent(&mut self, owner: &str, id: &str, sent: bool) {
        for kept in &mut self.0 {
            if kept.item.owner_session_id == owner && kept.item.id == id {
                kept.sent = sent;
            }
        }
    }

    pub(super) fn settle(&mut self, state: &State) {
        let Some(items) = view::visible(&state.chat.requests, state.connection.revision()) else {
            return;
        };
        self.0.retain(|kept| {
            let listed = matches!(kept.item.kind, RequestKind::Form(_))
                || items.iter().any(|item| {
                    std::mem::discriminant(&item.kind) == std::mem::discriminant(&kept.item.kind)
                });
            kept.session != state.chat.selected_session || !listed || items.contains(&kept.item)
        });
    }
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
    pub(super) fn palette_gates(&self) -> Vec<crate::palette::Gate> {
        let Some(revision) = self.state.connection.revision() else {
            return Vec::new();
        };
        view::dockable_requests(&self.state)
            .into_iter()
            .filter(|item| item.kind.is_gate())
            .map(|item| (RequestKey::new(revision, item), item))
            .filter(|(key, _)| !self.sent_requests.contains(key))
            .map(|(key, item)| crate::palette::Gate {
                key,
                kind: view::request_kind_label(&item.kind),
                title: view::safe_text(&item.title),
                answers: allow_decisions(&item.kind)
                    .into_iter()
                    .filter_map(|(label, _)| Answer::from_label(label))
                    .collect(),
            })
            .collect()
    }

    pub(super) fn decide_gate(
        &mut self,
        key: RequestKey,
        answer: Answer,
        window: &mut Window,
        cx: &mut App,
    ) {
        let decision = key.current(&self.state).and_then(|item| {
            allow_decisions(&item.kind)
                .into_iter()
                .find(|(label, _)| Answer::from_label(label) == Some(answer))
        });
        let Some((_, decision)) = decision else {
            self.notice = Some("The request changed. Open it again before answering.".into());
            return;
        };
        self.open_request(key.clone(), window, cx);
        self.answer(key, decision, window, cx);
    }

    pub(super) fn open_inspector_review(
        &mut self,
        key: RequestKey,
        window: &mut Window,
        cx: &mut App,
    ) {
        if !key
            .current(&self.state)
            .is_some_and(|item| matches!(item.kind, RequestKind::Review(_)))
        {
            return;
        }
        let opener = window.focused(cx);
        self.open_request(key.clone(), window, cx);
        if let Some(editor) = &mut self.request
            && editor.key == key
        {
            editor.inspector = true;
            editor.opener = opener;
            if let Some(handle) = &editor.opener {
                window.focus(handle, cx);
            }
        }
    }

    pub(super) fn park_hidden_review(&mut self) {
        if !self.inspector_review_open()
            && self.request.as_ref().is_some_and(|editor| editor.inspector)
        {
            self.park_review();
        }
    }

    pub(super) fn inspector_review_open(&self) -> bool {
        self.inspector_open()
            && self.companion.state.tab == crate::companion::Tab::Review
            && self.request.as_ref().is_some_and(|editor| editor.inspector)
    }

    pub(super) fn decision_dock_open(&self) -> bool {
        self.pane == Pane::Transcript
            && self
                .request
                .as_ref()
                .is_some_and(|editor| editor.docked && !editor.inspector)
    }

    fn decision_position(&self, key: &RequestKey) -> Option<(usize, usize)> {
        let revision = self.state.connection.revision()?;
        let items = view::dockable_requests(&self.state);
        let total = items.len();
        let index = items
            .iter()
            .position(|item| RequestKey::new(revision, item) == *key)?;
        Some((index, total))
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
        if let Some(items) =
            view::visible(&self.state.chat.requests, self.state.connection.revision())
            && view::is_suppressed_recovery_question(&item, items)
        {
            if let Some(recovery) = items.iter().find(|other| {
                matches!(other.kind, RequestKind::Review(ReviewKind::Recovery))
                    && (other.owner_session_id == item.owner_session_id || other.id == item.id)
            }) {
                let recovery_key = RequestKey::new(key.revision, recovery);
                if recovery_key != key {
                    self.open_request(recovery_key, window, cx);
                }
            }
            return;
        }
        let scope = review_scope(&self.state);
        if matches!(item.kind, RequestKind::Review(_)) && scope.is_none() {
            return;
        }
        let child = matches!(item.kind, RequestKind::ChildQuestion { .. });
        let docked = self.pane == Pane::Transcript
            && self.state.page == Page::Chat
            && self.state.chat.session.is_some();
        let inline = docked && direct_chat_question(&self.state, &item);
        self.collapsed_decision = None;
        if (docked || inline || matches!(item.kind, RequestKind::Review(_)))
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
            draft.editor.docked = docked;
            draft.editor.inspector = false;
            self.inputs.extend(draft.fields);
            self.request = Some(draft.editor);
            window.focus(&self.focus, cx);
            return;
        }
        let prior_pane = self.pane;
        if !child && !docked && !matches!(item.kind, RequestKind::Review(_)) {
            self.pane = Pane::Requests;
        }
        self.find = false;
        let opener = window.focused(cx);
        let submission = self.review_submissions.iter().find(|submission| {
            matches!(item.kind, RequestKind::Review(_))
                && scope.as_ref() == Some(&submission.scope)
                && submission.key == key
        });
        let (values, typed) = self.kept_answers.restore(&item);
        self.request = Some(RequestEditor {
            key: key.clone(),
            item,
            values,
            typed,
            opener,
            prior_pane,
            child_failure: None,
            inline_question: inline,
            docked,
            field_index: 0,
            review_status: submission.map(|submission| submission.status.clone()),
            review_sent: submission.is_some(),
            inspector: false,
            review_scope: scope,
        });
        if child {
            self.field(
                "request-field-child",
                "Type answer…",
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

    pub(super) fn collapse_or_dismiss_request(
        &mut self,
        window: &mut Window,
        cx: &mut App,
        collapse: bool,
    ) {
        if collapse
            && let Some(editor) = &self.request
            && editor.docked
            && !editor.inspector
            && editor.key.current(&self.state).is_some()
            && !self.sent_requests.contains(&editor.key)
            && !self.sent_child_answers.contains(&editor.key)
        {
            self.collapsed_decision = Some(editor.key.clone());
        }
        self.dismiss_request(window, cx);
        if !collapse {
            self.sync_decision_dock(window, cx);
        }
    }

    pub(super) fn reopen_collapsed_decision(&mut self, window: &mut Window, cx: &mut App) -> bool {
        let Some(key) = self.collapsed_decision.clone() else {
            return false;
        };
        if key.current(&self.state).is_none() {
            self.collapsed_decision = None;
            return false;
        }
        self.collapsed_decision = None;
        self.open_request(key, window, cx);
        true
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
        _window: &mut Window,
        _cx: &mut App,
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
            self.kept_answers
                .mark_sent(&key.owner_session_id, &key.id, true);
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
            self.sent_child_answers.push(key);
            if let Some(editor) = &mut self.request {
                editor.child_failure = None;
                if !child {
                    editor.review_status = Some("Submitting decision…".into());
                    editor.review_sent = true;
                }
            }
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
        let not_sent = result
            .outcome
            .as_ref()
            .is_err_and(crate::workspace::WorkspaceError::never_applied);
        let status = match &result.outcome {
            Ok(()) => "Review decision accepted.".to_owned(),
            Err(error) => error.to_string(),
        };
        if not_sent {
            self.kept_answers
                .mark_sent(&result.owner_session_id, &result.request_id, false);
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

    pub(super) fn sync_decision_dock(&mut self, window: &mut Window, cx: &mut App) {
        if self.state.page != ui::Page::Chat
            || self.pane != Pane::Transcript
            || self.state.chat.session.is_none()
        {
            return;
        }
        let Some(revision) = self.state.connection.revision() else {
            return;
        };
        let dockable: Vec<RequestKey> = view::dockable_requests(&self.state)
            .into_iter()
            .map(|item| RequestKey::new(revision, item))
            .collect();
        if self.collapsed_decision.as_ref().is_some_and(|key| {
            !dockable.contains(key)
                || self.sent_requests.contains(key)
                || self.sent_child_answers.contains(key)
        }) {
            self.collapsed_decision = None;
        }
        if self.request.as_ref().is_some_and(|editor| {
            editor.docked
                && !self.inspector_review_open()
                && (editor.inspector
                    || !dockable.contains(&editor.key)
                    || self.sent_requests.contains(&editor.key))
        }) {
            self.park_review();
            self.close_request();
        }
        if self.request.is_some()
            || self.collapsed_decision.is_some()
            || self.palette.is_open()
            || self.find
            || self.dialog
            || self.tools.is_some()
            || self.system.is_some()
            || self.appearance_dialog.is_some()
        {
            return;
        }
        let next = next_dockable_key(&self.state, &self.sent_requests, &self.sent_child_answers);
        if let Some(key) = next {
            let retained = self.meeting.as_ref().and_then(|_| window.focused(cx));
            self.open_request(key, window, cx);
            if let Some(focus) = retained {
                window.focus(&focus, cx);
            }
        }
    }

    pub(super) fn decision_dock(
        &mut self,
        palette: presentation::ShellPalette,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<gpui::Stateful<Div>> {
        if self.decision_dock_open() {
            return Some(
                div()
                    .id("decision-dock")
                    .scene_probe("decision-dock")
                    .role(Role::Group)
                    .aria_label("Pending decision")
                    .max_h(px(420.))
                    .overflow_y_scroll()
                    .px(px(20.))
                    .py_4()
                    .bg(rgb(palette.sheet))
                    .rounded(px(8.))
                    .shadow(super::shell::lifted(palette))
                    .child(self.request_panel(window, cx)),
            );
        }
        let key = self.collapsed_decision.clone()?;
        let item = key.current(&self.state)?.clone();
        Some(collapsed_dock_card(
            key,
            &item,
            palette,
            self.sender.clone(),
        ))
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
        let not_sent = result
            .outcome
            .as_ref()
            .is_err_and(crate::workspace::WorkspaceError::never_applied);
        if not_sent {
            self.kept_answers
                .mark_sent(&key.owner_session_id, &key.id, false);
        }
        if !self.sent_child_answers.contains(&key) {
            return;
        }
        if not_sent {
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
                    self.collapse_or_dismiss_request(window, cx, false);
                }
                Err(error) => {
                    if let Some(editor) = &mut self.request {
                        editor.answer_failed(&error);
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
                Err(error) => editor.answer_failed(&error),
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
        let palette = self.window_palette(window);
        let mut panel = shell::paper(column(), palette)
            .flex_none()
            .p_3()
            .gap_2()
            .border_color(rgb(palette.warning_graphic))
            .child(gpui_view::ChildQuestion {
                row: question,
                editing: true,
            })
            .child(answer_box(field, palette))
            .child(self.button("cancel-child-answer", "Cancel", None, Action::CloseRequest));
        if let Some(failure) = failure {
            panel = panel.child(
                div()
                    .id("child-answer-feedback")
                    .role(Role::Status)
                    .aria_label(failure.clone())
                    .scene_probe("child-answer-feedback")
                    .child(failure),
            );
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
        self.keep_answer();
    }

    pub(super) fn request_value(&mut self, index: usize, value: AnswerValue) {
        if let Some(editor) = &mut self.request {
            if editor.values.get(&index) == Some(&value) {
                editor.values.remove(&index);
            } else {
                editor.values.insert(index, value);
            }
        }
        self.keep_answer();
    }

    pub(super) fn keep_answer(&mut self) {
        let Some(editor) = &mut self.request else {
            return;
        };
        if editor.review_sent || self.sent_child_answers.contains(&editor.key) {
            return;
        }
        for (id, input) in &self.inputs {
            if id.starts_with("request-field-") {
                editor.typed.insert(id.clone(), input.text());
            }
        }
        editor.typed.retain(|_, text| !text.is_empty());
        self.kept_answers
            .keep(&self.state, &editor.item, &editor.values, &editor.typed);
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
        let dark = matches!(
            window.appearance(),
            WindowAppearance::Dark | WindowAppearance::VibrantDark
        );
        let palette = self.appearance.palette(dark);
        let mut panel = column().border_b_1().border_color(rgb(palette.divider));
        let (multiple, custom) = modes;
        let inline = self.screen_index.decision == Some(89);
        if inline {
            panel = column().gap_3();
        }
        let mut chips = div().flex().flex_wrap().gap_2();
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
            let accessible = format!("{label}: {choice_label}");
            let action = Action::RequestChoice(index, choice.value.clone(), multiple);
            let sender = self.sender.clone();
            if inline {
                chips = chips.child(
                    gpui_view::action_button(
                        id,
                        choice_label,
                        accessible,
                        Some(pressed),
                        Rc::new(move || {
                            let _ = sender.try_send(action.clone());
                        }),
                    )
                    .px(px(14.))
                    .py(px(8.))
                    .rounded(px(10.))
                    .border_1()
                    .border_color(rgb(palette.divider))
                    .bg(rgb(if pressed {
                        palette.accent_graphic
                    } else {
                        palette.sheet
                    }))
                    .when(pressed, |chip| chip.text_color(rgb(palette.canvas))),
                );
                continue;
            }
            panel = panel.child(choice_row(
                id,
                choice_label,
                accessible,
                pressed,
                palette,
                Rc::new(move || {
                    let _ = sender.try_send(action.clone());
                }),
            ));
        }
        if inline && !custom {
            return panel.child(chips);
        }
        if custom {
            let enter = self
                .request
                .as_ref()
                .and_then(|editor| match &editor.item.kind {
                    RequestKind::Review(ReviewKind::Question(questions))
                        if questions.len() == 1 && options.is_empty() =>
                    {
                        Some(Action::Companion(companion::Action::SubmitReviewText(
                            editor.key.clone(),
                        )))
                    }
                    _ => None,
                });
            let field = self.field(
                &format!("request-field-{index}"),
                &format!("{label}: your own answer"),
                "",
                enter,
                window,
                cx,
            );
            if options.is_empty() && self.inspector_review_open() {
                return panel.child(answer_box(field, palette));
            }
            if inline {
                return panel
                    .child(
                        div()
                            .text_size(px(13.))
                            .text_color(rgb(palette.secondary_ink))
                            .child("Your answer"),
                    )
                    .child(answer_box(field, palette))
                    .child(chips);
            }
            panel = panel.child(
                column()
                    .gap_2()
                    .pt_4()
                    .child(
                        div()
                            .flex()
                            .items_baseline()
                            .gap_2()
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .child("Your own answer"),
                            )
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(rgb(palette.tertiary_ink))
                                    .child("(optional)"),
                            ),
                    )
                    .child(answer_box(field, palette)),
            );
        }
        panel
    }

    pub(super) fn request_panel(&mut self, window: &mut Window, cx: &mut App) -> gpui::AnyElement {
        let item = self.request.as_ref().map(|editor| editor.item.clone());
        let panel = self.request_content(window, cx);
        match item {
            Some(item) => request_group(panel, &item).into_any_element(),
            None => panel.into_any_element(),
        }
    }

    fn request_content(&mut self, window: &mut Window, cx: &mut App) -> Div {
        use RequestKind as K;
        use ReviewKind as R;
        let Some(editor) = &self.request else {
            return div();
        };
        let (key, item, docked, field_index) = (
            editor.key.clone(),
            editor.item.clone(),
            editor.docked,
            editor.field_index,
        );
        let dark = matches!(
            window.appearance(),
            WindowAppearance::Dark | WindowAppearance::VibrantDark
        );
        let palette = self.appearance.palette(dark);
        let position = self.decision_position(&key);
        let header_text = view::request_header(&item, Some(field_index), position);
        let eyebrow = {
            let (kind, rest) = header_text
                .split_once(" · ")
                .unwrap_or((header_text.as_str(), ""));
            let (ink, dot) = (palette.warning_ink, palette.warning_graphic);
            div()
                .flex()
                .items_center()
                .gap_2()
                .min_w_0()
                .text_size(px(crate::presentation::tokens::LABEL.size))
                .child(shell::state_mark(kind.to_uppercase(), ink, dot))
                .when(!rest.is_empty(), |line| {
                    line.child(div().text_color(rgb(palette.tertiary_ink)).child("·"))
                        .child(
                            div()
                                .min_w_0()
                                .text_color(rgb(palette.secondary_ink))
                                .child(rest.to_owned()),
                        )
                })
        };
        let header = div()
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .child(eyebrow)
            .child(if docked {
                let sender = self.sender.clone();
                gpui_view::action_button_with_body(
                    "close-request".into(),
                    div()
                        .font_family(crate::fonts::MONO_FAMILY)
                        .text_size(px(12.))
                        .text_color(rgb(palette.tertiary_ink))
                        .child("esc"),
                    "Collapse decision (Esc)".into(),
                    None,
                    Rc::new(move || {
                        let _ = sender.try_send(Action::CloseRequest);
                    }),
                )
                .px_1()
                .py_0()
                .rounded(px(4.))
                .hover(move |style| crate::gpui_host::shell::raise(style, palette))
            } else {
                shell::text_action(
                    self.button(
                        "close-request",
                        "Back to pending requests",
                        None,
                        Action::CloseRequest,
                    ),
                    palette,
                )
            });
        let header = header
            .pb_3()
            .border_b_1()
            .border_color(rgb(palette.divider));
        let compact = self.inspector_review_open();
        let mut panel = if compact {
            column().gap_1()
        } else {
            column().gap_3().child(header)
        };
        if let Some(facts) = decision_fact_rows(&item, palette.secondary_ink, compact) {
            panel = panel.child(
                facts
                    .p_3()
                    .rounded(px(6.))
                    .bg(rgb(palette.recess))
                    .border_1()
                    .border_color(rgb(palette.divider)),
            );
        }
        if let Some(status) = &editor.review_status {
            panel = panel.child(
                div()
                    .id("decision-feedback")
                    .role(Role::Status)
                    .aria_label(view::safe_text(status))
                    .scene_probe("decision-feedback")
                    .child(view::safe_text(status)),
            );
            if editor.review_sent {
                return panel;
            }
        }
        if key.current(&self.state) != Some(&item) {
            return panel.child("Refreshing request…");
        }
        if matches!(
            item.kind,
            K::ChildQuestion { .. } | K::Review(R::SubagentQuestion)
        ) && view::visible(&self.state.chat.requests, self.state.connection.revision())
            .is_none_or(|items| view::is_suppressed_recovery_question(&item, items))
        {
            return panel;
        }
        let review = matches!(&item.kind, K::Review(_));
        let mut decisions = Vec::new();
        let mut extra_actions = div().flex().flex_wrap().gap_2();
        let mut has_extra_actions = false;
        match &item.kind {
            K::Permission { .. }
            | K::Guardrail
            | K::Review(R::Permission { .. } | R::Guardrail) => {
                decisions.extend(allow_decisions(&item.kind));
                if matches!(&item.kind, K::Guardrail)
                    && self.state.chat.selected_session.as_deref()
                        == Some(item.owner_session_id.as_str())
                {
                    for (label, action) in [
                        ("Cancel guardrail request", ui::GuardrailRecovery::Cancel),
                        (
                            "Retry presenting guardrail request",
                            ui::GuardrailRecovery::Retry,
                        ),
                    ] {
                        has_extra_actions = true;
                        extra_actions = extra_actions.child(
                            shell::text_action(
                                self.button(
                                    label,
                                    label,
                                    None,
                                    Action::Recover(key.clone(), action),
                                ),
                                palette,
                            )
                            .when(action == ui::GuardrailRecovery::Cancel, |button| {
                                button.text_color(rgb(palette.danger_ink))
                            }),
                        );
                    }
                }
            }
            K::Form(fields) | K::Review(R::Form(fields)) => {
                let mut body = column().gap_2();
                if !item.title.is_empty() {
                    body = body.child(headline(&view::safe_text(&item.title), palette));
                }
                let refused = editor
                    .review_status
                    .as_deref()
                    .and_then(|status| refused_field(status, fields))
                    .map(|(index, reason)| (index, view::safe_text(reason)));
                for (index, field) in fields.iter().enumerate() {
                    let reason = refused
                        .as_ref()
                        .filter(|(refused, _)| *refused == index)
                        .map(|(_, reason)| reason.clone());
                    let marked = reason.is_some();
                    let label = view::safe_text(&field.title);
                    let accessible = form_field_label(field);
                    body = body.child(
                        div()
                            .pt_2()
                            .text_size(px(13.))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .child(label.clone()),
                    );
                    if let Some(description) = &field.description {
                        body = body.child(
                            div()
                                .text_size(px(12.))
                                .text_color(rgb(palette.secondary_ink))
                                .child(view::safe_text(description)),
                        );
                    }
                    if !field.when.is_empty() {
                        body = body.child(conditional_note());
                    }
                    if let Some(reason) = reason {
                        body = body.child(
                            div()
                                .id(("request-field-refusal", index))
                                .role(Role::Status)
                                .aria_label(format!("{label}: {reason}"))
                                .text_size(px(12.))
                                .text_color(rgb(palette.danger_ink))
                                .child(reason),
                        );
                    }
                    match &field.kind {
                        FieldKind::Text | FieldKind::Number { .. } => {
                            let field = self.field(
                                &format!("request-field-{index}"),
                                &accessible,
                                "",
                                None,
                                window,
                                cx,
                            );
                            body = body.child(answer_box(field, palette).when(marked, |answer| {
                                answer.border_color(rgb(palette.danger_ink))
                            }))
                        }
                        FieldKind::Choice {
                            options,
                            multiple,
                            custom,
                        } => {
                            body = body.child(self.choice_fields(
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
                                let sender = self.sender.clone();
                                let action = Action::RequestValue(index, value);
                                body = body.child(choice_row(
                                    format!("request-value-{index}-{name}"),
                                    (*name).to_owned(),
                                    format!("{label}: {name}"),
                                    pressed,
                                    palette,
                                    Rc::new(move || {
                                        let _ = sender.try_send(action.clone());
                                    }),
                                ));
                            }
                        }
                    }
                }
                panel = panel.child(body);
                has_extra_actions = true;
                let sender = self.sender.clone();
                let action = Action::Form(key.clone());
                extra_actions = extra_actions.child(gpui_view::gate_decision(
                    "submit-form".into(),
                    "Submit form",
                    None,
                    palette,
                    Rc::new(move || {
                        let _ = sender.try_send(action.clone());
                    }),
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
                let mut body = column().gap_2();
                for (index, q) in questions.iter().enumerate() {
                    let label = view::safe_text(&q.title);
                    let mode = match (q.multiple, q.custom) {
                        (false, false) => "single choice",
                        (true, false) => "multiple choice",
                        (false, true) => "single choice or your own answer",
                        (true, true) => "multiple choice or your own answer",
                    };
                    body = body
                        .when(!compact || label != view::safe_text(&item.title), |body| {
                            body.child(headline(&label, palette))
                        })
                        .when(!compact || !q.choices.is_empty(), |body| {
                            body.child(
                                div()
                                    .pb_3()
                                    .text_size(px(13.))
                                    .text_color(rgb(palette.secondary_ink))
                                    .child(mode),
                            )
                        })
                        .child(self.choice_fields(
                            index,
                            &label,
                            &q.choices,
                            (q.multiple, q.custom),
                            window,
                            cx,
                        ));
                }
                panel = panel.child(body);
                has_extra_actions = true;
                if self.request_decision(&item.kind).is_ok() {
                    extra_actions = extra_actions.child(self.text_action(
                        "submit-answers",
                        "Send answer",
                        Action::Form(key.clone()),
                        palette,
                    ));
                } else {
                    extra_actions = extra_actions.child(
                        div()
                            .text_color(rgb(palette.tertiary_ink))
                            .child(disabled("Send answer")),
                    );
                }
                decisions.push(if review {
                    (
                        "Dismiss review",
                        Decision::Review(ReviewDecision::DismissQuestion),
                    )
                } else {
                    ("Reject question", Decision::RejectQuestion)
                });
            }
            K::ChildQuestion { .. } => {
                let failure = self
                    .request
                    .as_ref()
                    .and_then(|editor| editor.child_failure.clone());
                let sent = self.sent_child_answers.contains(&key);
                let blocked = view::child_answer_blocked(&self.state);
                let field = self.field(
                    "request-field-child",
                    "Type answer…",
                    "",
                    Some(Action::Form(key.clone())),
                    window,
                    cx,
                );
                if let Some(input) = self.inputs.get("request-field-child") {
                    input.set_editable(!sent && !blocked);
                }
                panel = panel.child(answer_box(field, palette));
                if let Some(failure) = failure {
                    panel = panel.child(
                        div()
                            .id("child-answer-feedback")
                            .role(Role::Status)
                            .aria_label(failure.clone())
                            .scene_probe("child-answer-feedback")
                            .child(failure),
                    );
                } else if sent {
                    panel = panel.child("Sending answer…");
                } else if blocked {
                    panel = panel.child("Resolve the pending review before answering.");
                }
                if !sent && !blocked {
                    has_extra_actions = true;
                    extra_actions = extra_actions.child(self.text_action(
                        "send-child-answer",
                        "Send answer",
                        Action::Form(key.clone()),
                        palette,
                    ));
                }
            }
            K::Review(R::SubagentQuestion) => {
                let field = self.field("request-field-0", "Type answer…", "", None, window, cx);
                panel = panel.child(answer_box(field, palette));
                has_extra_actions = true;
                extra_actions = extra_actions.child(self.text_action(
                    "submit-child-answer",
                    "Send answer",
                    Action::Form(key.clone()),
                    palette,
                ));
                decisions.push((
                    "Dismiss review",
                    Decision::Review(ReviewDecision::DismissSubagentQuestion),
                ));
            }
            K::Review(R::Recovery) => decisions.extend([
                (
                    "Continue",
                    Decision::Review(ReviewDecision::ContinueRecovery),
                ),
                ("Stop", Decision::Review(ReviewDecision::StopRecovery)),
            ]),
        }
        if compact {
            let mut actions = div()
                .flex()
                .flex_wrap()
                .gap_3()
                .when(has_extra_actions, |row| row.child(extra_actions));
            if decisions
                .iter()
                .any(|(label, _)| decision_key(label).is_some())
            {
                return panel.child(actions.child(decision_action_buttons(
                    &key,
                    decisions,
                    palette,
                    self.sender.clone(),
                )));
            }
            for (label, decision) in decisions {
                actions = actions.child(
                    self.text_action(label, label, Action::Answer(key.clone(), decision), palette)
                        .bg(rgb(palette.sheet))
                        .px_0(),
                );
            }
            return panel.child(actions.capture_key_down(block_held_activation));
        }
        let decisions = decision_action_buttons(&key, decisions, palette, self.sender.clone())
            .when(
                docked
                    && self.atelier_view == crate::atelier::View::Timeline
                    && item.kind.is_gate(),
                |actions| actions.scene_probe("timeline-gate-actions"),
            );
        panel.child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_4()
                .pt_1()
                .when(has_extra_actions, |row| {
                    row.child(
                        extra_actions
                            .gap_4()
                            .capture_key_down(block_held_activation),
                    )
                })
                .child(decisions),
        )
    }

    /// A text action: bold accent ink, no frame or fill.
    fn text_action(
        &self,
        id: &str,
        label: &str,
        action: Action,
        palette: presentation::ShellPalette,
    ) -> gpui::Stateful<Div> {
        shell::text_action(self.button(id, label, None, action), palette)
            .when(self.inspector_review_open(), |button| {
                button.bg(rgb(palette.sheet))
            })
            .font_weight(gpui::FontWeight::SEMIBOLD)
    }
}

fn request_text(item: &ui::PendingRequest) -> String {
    use RequestKind as K;
    use ReviewKind as R;
    let mut lines = vec![view::safe_text(&item.title)];
    match &item.kind {
        K::Form(fields) | K::Review(R::Form(fields)) => {
            for field in fields {
                lines.push(view::safe_text(&field.title));
                lines.extend(field.description.as_deref().map(view::safe_text));
            }
        }
        K::Question(questions) | K::Review(R::Question(questions)) => {
            lines.extend(
                questions
                    .iter()
                    .map(|question| view::safe_text(&question.title)),
            );
        }
        K::Permission { .. }
        | K::Guardrail
        | K::ChildQuestion { .. }
        | K::Review(R::Permission { .. } | R::Guardrail | R::SubagentQuestion | R::Recovery) => {
            lines.insert(0, view::request_header(item, None, None));
            let owner = view::safe_text(&item.owner_session_id);
            let recovery = matches!(item.kind, K::Review(R::Recovery));
            lines.extend(
                view::request_fact_rows(item)
                    .into_iter()
                    .filter(|(label, value)| !(recovery && label == "Session" && value == &owner))
                    .map(|(label, value)| {
                        if label.is_empty() {
                            value
                        } else {
                            format!("{label}: {value}")
                        }
                    }),
            );
        }
    }
    lines.retain(|line| !line.is_empty());
    lines.dedup();
    lines.join("\n")
}

fn conditional_note() -> gpui::Stateful<Div> {
    gpui_view::says(
        div(),
        Role::Label,
        "This field applies only when the preceding answers match its conditions.",
    )
}

fn request_group(panel: Div, item: &ui::PendingRequest) -> gpui::Stateful<Div> {
    let text = request_text(item);
    panel
        .id("request-question")
        .role(Role::Group)
        .when(!text.is_empty(), |group| group.aria_label(text))
}

/// The serif question headline of a request editor.
fn headline(text: &str, palette: presentation::ShellPalette) -> Div {
    div()
        .pt_2()
        .font_family(crate::fonts::SANS_FAMILY)
        .text_size(px(22.))
        .line_height(px(30.))
        .text_color(rgb(palette.ink))
        .child(text.to_owned())
}

/// One answer option as a dividered row; the chosen one carries an accent leading bar,
/// bold ink and a `selected` mark instead of a fill.
fn choice_row(
    id: String,
    label: String,
    accessible: String,
    pressed: bool,
    palette: presentation::ShellPalette,
    activate: Rc<dyn Fn()>,
) -> gpui::Stateful<Div> {
    gpui_view::action_button_with_body(
        id,
        div()
            .flex()
            .items_center()
            .justify_between()
            .gap_3()
            .w_full()
            .child(div().min_w_0().child(label))
            .when(pressed, |row| {
                row.child(
                    div()
                        .flex_none()
                        .text_size(px(crate::presentation::tokens::LABEL.size))
                        .text_color(rgb(palette.current_ink))
                        .child("selected"),
                )
            }),
        accessible,
        Some(pressed),
        activate,
    )
    .capture_key_down(block_held_activation)
    .w_full()
    .min_h(px(44.))
    .flex()
    .items_center()
    .pl(px(if pressed { 15. } else { 18. }))
    .pr_3()
    .py_2()
    .rounded_none()
    .border_t_1()
    .border_color(rgb(palette.divider))
    .text_size(px(14.))
    .text_color(rgb(if pressed {
        palette.ink
    } else {
        palette.secondary_ink
    }))
    .when(pressed, |row| {
        row.border_l(px(3.))
            .border_color(rgb(palette.accent_graphic))
            .bg(rgb(palette.hover))
    })
    .when(!pressed, |row| {
        row.hover(move |style| crate::gpui_host::shell::raise(style, palette))
    })
}

fn refused_field<'a>(status: &'a str, fields: &[ui::FormField]) -> Option<(usize, &'a str)> {
    let reason = status.strip_prefix("Not sent: ")?;
    fields
        .iter()
        .enumerate()
        .filter_map(|(index, field)| {
            let rest = reason.strip_suffix(field.key.as_str())?;
            Some((index, rest.strip_suffix(": ")?))
        })
        .min_by_key(|(_, rest)| rest.len())
}

fn form_field_label(field: &ui::FormField) -> String {
    let requirement = if field.required {
        "required"
    } else {
        "optional"
    };
    format!("{}, {requirement}", view::safe_text(&field.title))
}

/// A recessed text box around a native answer field.
fn answer_box(field: AnyElement, palette: presentation::ShellPalette) -> Div {
    div()
        .min_h(px(44.))
        .px_3()
        .py_2()
        .rounded(px(6.))
        .border_1()
        .border_color(rgb(palette.divider))
        .bg(rgb(palette.recess))
        .child(field)
}

pub(super) fn next_dockable_key(
    state: &State,
    sent_requests: &[RequestKey],
    sent_child_answers: &[RequestKey],
) -> Option<RequestKey> {
    let revision = state.connection.revision()?;
    view::dockable_requests(state)
        .into_iter()
        .map(|item| RequestKey::new(revision, item))
        .find(|key| {
            if sent_requests.contains(key) || sent_child_answers.contains(key) {
                return false;
            }
            let Some(item) = key.current(state) else {
                return false;
            };
            !matches!(item.kind, RequestKind::ChildQuestion { .. })
                || !view::child_answer_blocked(state)
        })
}

fn request_matches_screen(item: &ui::PendingRequest, id: usize) -> bool {
    let kind = &item.kind;
    let question_form = item.is_question_form();
    match id {
        89 if question_form => true,
        89 => matches!(
            kind,
            RequestKind::Question(_)
                | RequestKind::ChildQuestion { .. }
                | RequestKind::Review(ReviewKind::Question(_) | ReviewKind::SubagentQuestion)
        ),
        90 => {
            !question_form
                && matches!(
                    kind,
                    RequestKind::Form(_) | RequestKind::Review(ReviewKind::Form(_))
                )
        }
        91 => matches!(
            kind,
            RequestKind::Guardrail | RequestKind::Review(ReviewKind::Guardrail)
        ),
        92 => matches!(
            kind,
            RequestKind::Permission { .. } | RequestKind::Review(ReviewKind::Permission { .. })
        ),
        93 => matches!(kind, RequestKind::Review(ReviewKind::Recovery)),
        _ => false,
    }
}

pub(super) fn request_key_for_screen(
    state: &State,
    sent_requests: &[RequestKey],
    sent_child_answers: &[RequestKey],
    id: usize,
) -> Option<(RequestKey, bool)> {
    let revision = state.connection.revision()?;
    let items = view::visible(&state.chat.requests, Some(revision))?;
    let child_blocked = view::child_answer_blocked(state);
    let mut rows: Vec<&ui::PendingRequest> = items
        .iter()
        .filter(|item| {
            !view::is_suppressed_recovery_question(item, items)
                && request_matches_screen(item, id)
                && (!matches!(item.kind, RequestKind::ChildQuestion { .. }) || !child_blocked)
        })
        .collect();
    rows.sort_by_key(|item| item.created.unwrap_or(u64::MAX));
    rows.into_iter().find_map(|item| {
        let key = RequestKey::new(revision, item);
        if sent_requests.contains(&key) || sent_child_answers.contains(&key) {
            return None;
        }
        Some((key, matches!(item.kind, RequestKind::Review(_))))
    })
}

fn decision_fact_rows(item: &ui::PendingRequest, secondary: u32, compact: bool) -> Option<Div> {
    let mut fact_rows = view::request_fact_rows(item);
    if matches!(item.kind, RequestKind::Review(ReviewKind::Recovery)) {
        fact_rows.retain(|(label, value)| {
            !(label == "Session" && value == &view::safe_text(&item.owner_session_id))
        });
    }
    if compact {
        fact_rows.retain(|(label, value)| {
            label != "Session" && !(label == "Action" && value == &view::safe_text(&item.title))
        });
        if let ui::DisplayValue::Fields(fields) = &item.details {
            for (key, label) in [("target", "Target"), ("scope", "Scope")] {
                if let Some(value) = fields.get(key)
                    && !fact_rows.iter().any(|(name, _)| name == label)
                {
                    fact_rows.push((label.into(), view::display(value)));
                }
            }
        }
    }
    if fact_rows.is_empty() {
        return None;
    }
    let mut facts = column().gap_1();
    for (label, value) in fact_rows {
        if label.is_empty() {
            facts = facts.child(div().min_w_0().child(value));
        } else {
            facts = facts.child(
                div()
                    .flex()
                    .gap_3()
                    .min_w_0()
                    .child(
                        div()
                            .when(compact, |row| row.w(px(68.)))
                            .when(!compact, |row| row.w_32())
                            .flex_none()
                            .text_color(rgb(secondary))
                            .child(label),
                    )
                    .child(div().flex_1().min_w_0().child(value)),
            );
        }
    }
    Some(facts)
}

fn block_held_activation(event: &gpui::KeyDownEvent, _: &mut Window, cx: &mut App) {
    if event.is_held && matches!(event.keystroke.key.as_str(), "enter" | "space") {
        cx.stop_propagation();
    }
}

fn decision_action_buttons(
    key: &RequestKey,
    decisions: Vec<(&'static str, Decision)>,
    palette: presentation::ShellPalette,
    sender: Sender<Action>,
) -> Div {
    let shortcuts = decisions
        .iter()
        .filter_map(|(label, decision)| {
            decision_key(label).map(|hint| (hint, Action::Answer(key.clone(), decision.clone())))
        })
        .collect::<Vec<_>>();
    let keyboard = sender.clone();
    let mut actions = div()
        .scene_probe(&format!(
            "decision-actions:{}:{}:{}",
            key.revision, key.owner_session_id, key.id
        ))
        .flex()
        .flex_wrap()
        .gap_1()
        .pt_2()
        .border_t_1()
        .border_color(rgb(palette.divider))
        .capture_key_down(block_held_activation)
        .on_key_down(move |event, _, cx| {
            let stroke = &event.keystroke;
            if event.is_held || stroke.modifiers != Default::default() {
                return;
            }
            if let Some((_, action)) = shortcuts.iter().find(|(hint, _)| *hint == stroke.key) {
                let _ = keyboard.try_send(action.clone());
                cx.stop_propagation();
            }
        });
    for (label, decision) in decisions {
        let sender = sender.clone();
        let action = Action::Answer(key.clone(), decision);
        actions = actions.child(gpui_view::gate_decision(
            label.into(),
            label,
            decision_key(label),
            palette,
            Rc::new(move || {
                let _ = sender.try_send(action.clone());
            }),
        ));
    }
    actions
}

fn collapsed_dock_card(
    key: RequestKey,
    item: &ui::PendingRequest,
    palette: presentation::ShellPalette,
    sender: Sender<Action>,
) -> gpui::Stateful<Div> {
    let label = view::collapsed_decision_label(item);
    div()
        .id("decision-dock-collapsed")
        .scene_probe("decision-dock-collapsed")
        .role(Role::Group)
        .aria_label(label.clone())
        .px_3()
        .py_2()
        .bg(rgb(palette.sheet))
        .border_1()
        .border_color(rgb(palette.warning_graphic))
        .rounded(px(8.))
        .shadow(shell::paper_shadow(palette))
        .child(shell::text_action(
            gpui_view::action_button(
                "reopen-decision-dock".into(),
                label.clone(),
                label,
                None,
                Rc::new(move || {
                    let _ = sender.try_send(Action::OpenRequest(key.clone()));
                }),
            ),
            palette,
        ))
}

pub(super) fn allow_decisions(kind: &RequestKind) -> Vec<(&'static str, Decision)> {
    use RequestKind as K;
    use ReviewKind as R;
    let session = match kind {
        K::Permission { allow_always } | K::Review(R::Permission { allow_always }) => *allow_always,
        _ => true,
    };
    [
        (Answer::Deny, Allow::Reject),
        (Answer::Once, Allow::Once),
        (Answer::Always, Allow::Always),
    ]
    .into_iter()
    .filter(|(_, reply)| *reply != Allow::Always || session)
    .map(|(answer, reply)| {
        let label = answer.label();
        let decision = match kind {
            K::Permission { .. } => Decision::Permission {
                reply,
                message: None,
            },
            K::Review(R::Permission { .. }) => Decision::Review(ReviewDecision::Permission(reply)),
            K::Review(_) => Decision::Review(ReviewDecision::Guardrail(reply)),
            _ => Decision::Guardrail(reply),
        };
        (label, decision)
    })
    .collect()
}

pub(super) fn decision_key(label: &str) -> Option<&'static str> {
    Answer::from_label(label).map(Answer::key)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_request_group_is_named_by_the_question_or_decision_it_shows() {
        use gpui::{Element as _, IntoElement as _};
        let request = |title: &str, kind| ui::PendingRequest {
            id: "req_1".into(),
            owner_session_id: "ses_owner".into(),
            title: title.into(),
            details: ui::DisplayValue::Fields(Default::default()),
            kind,
            created: None,
        };
        let named = |item: &ui::PendingRequest| {
            let group = request_group(div(), item).into_element();
            assert_eq!(group.a11y_role(), Some(Role::Group));
            let mut node = gpui::accesskit::Node::new(Role::Group);
            group.write_a11y_info(&mut node);
            node.label().map(str::to_owned)
        };
        let form = request(
            "Release checks",
            RequestKind::Form(vec![ui::FormField {
                key: "checks".into(),
                title: "Which checks should run?".into(),
                description: Some("Pick every check this release needs.".into()),
                required: true,
                when: Vec::new(),
                kind: ui::FieldKind::Text,
            }]),
        );
        assert_eq!(
            named(&form).as_deref(),
            Some("Release checks\nWhich checks should run?\nPick every check this release needs.")
        );
        for kind in [
            RequestKind::Guardrail,
            RequestKind::Permission {
                allow_always: false,
            },
        ] {
            let item = request("shell", kind);
            assert!(named(&item).is_some_and(|label| label.contains("shell")));
        }
    }

    #[test]
    fn permission_and_guardrail_requests_share_one_decision_row() {
        let labels = |kind: RequestKind| {
            allow_decisions(&kind)
                .into_iter()
                .map(|(label, _)| label)
                .collect::<Vec<_>>()
        };
        let row = vec!["Deny", "Allow once", "Allow for this Session"];
        assert_eq!(labels(RequestKind::Guardrail), row);
        assert_eq!(labels(RequestKind::Review(ReviewKind::Guardrail)), row);
        assert_eq!(labels(RequestKind::Permission { allow_always: true }), row);
        assert_eq!(
            labels(RequestKind::Review(ReviewKind::Permission {
                allow_always: true
            })),
            row
        );
        assert_eq!(
            labels(RequestKind::Permission {
                allow_always: false
            }),
            row[..2]
        );
        assert_eq!(
            allow_decisions(&RequestKind::Guardrail),
            vec![
                ("Deny", Decision::Guardrail(Allow::Reject)),
                ("Allow once", Decision::Guardrail(Allow::Once)),
                ("Allow for this Session", Decision::Guardrail(Allow::Always)),
            ]
        );
        assert_eq!(
            allow_decisions(&RequestKind::Review(ReviewKind::Guardrail))[2].1,
            Decision::Review(ReviewDecision::Guardrail(Allow::Always))
        );
        assert_eq!(
            allow_decisions(&RequestKind::Permission {
                allow_always: false
            })[1]
                .1,
            Decision::Permission {
                reply: Allow::Once,
                message: None
            }
        );
    }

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
            removed: false,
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
            created: None,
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

    #[gpui::test]
    fn keyed_decisions_answer_from_their_key_only_while_the_row_has_focus(
        cx: &mut gpui::TestAppContext,
    ) {
        struct Row {
            key: RequestKey,
            sender: Sender<Action>,
        }

        impl Render for Row {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                decision_action_buttons(
                    &self.key,
                    allow_decisions(&RequestKind::Guardrail),
                    presentation::shell_palette("dark", true),
                    self.sender.clone(),
                )
            }
        }

        let key = RequestKey {
            revision: 3,
            owner_session_id: "ses_1".into(),
            id: "grq_1".into(),
        };
        let (sender, receiver) = async_channel::unbounded();
        let row = key.clone();
        let (_, cx) = cx.add_window_view(move |_, _| Row { key: row, sender });
        cx.simulate_keystrokes("y");
        assert!(receiver.try_recv().is_err());
        cx.update(|window, cx| window.focus_next(cx));
        cx.simulate_keystrokes("y");
        let Ok(Action::Answer(answered, Decision::Guardrail(Allow::Once))) = receiver.try_recv()
        else {
            panic!("expected y to answer Allow once");
        };
        assert_eq!(answered, key);
        for key in ["y", "enter", "space"] {
            cx.update(|window, cx| {
                window.dispatch_event(
                    gpui::PlatformInput::KeyDown(gpui::KeyDownEvent {
                        keystroke: gpui::Keystroke::parse(key).unwrap(),
                        is_held: true,
                        prefer_character_input: false,
                    }),
                    cx,
                );
            });
            assert!(
                receiver.try_recv().is_err(),
                "held {key} repeated a decision"
            );
        }
        cx.simulate_keystrokes("n");
        assert!(matches!(
            receiver.try_recv(),
            Ok(Action::Answer(_, Decision::Guardrail(Allow::Reject)))
        ));
        cx.simulate_keystrokes("cmd-a");
        assert!(receiver.try_recv().is_err());
    }

    #[gpui::test]
    fn immediate_dock_surfaces_oldest_request_advances_on_settlement_and_collapses_on_escape_preserving_draft(
        cx: &mut gpui::TestAppContext,
    ) {
        struct DockFixture {
            state: State,
            draft: DraftEditor,
            collapsed: Option<RequestKey>,
            sent: Vec<RequestKey>,
            sender: Sender<Action>,
        }

        impl Render for DockFixture {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let palette = presentation::shell_palette("dark", true);
                let mut container = column().size_full().gap_2();
                if let Some(key) = self.collapsed.clone()
                    && let Some(item) = key.current(&self.state)
                {
                    container = container.child(collapsed_dock_card(
                        key,
                        item,
                        palette,
                        self.sender.clone(),
                    ));
                } else if let Some(key) = next_dockable_key(&self.state, &self.sent, &[])
                    && let Some(item) = key.current(&self.state)
                {
                    let all = view::dockable_requests(&self.state);
                    let pos = self.state.connection.revision().and_then(|rev| {
                        all.iter()
                            .position(|row| RequestKey::new(rev, row) == key)
                            .map(|idx| (idx, all.len()))
                    });
                    let header = view::request_header(item, None, pos);
                    let mut card = column().gap_3().child(title(&header));
                    if let Some(facts) = decision_fact_rows(item, palette.secondary_ink, false) {
                        card = card.child(facts);
                    }
                    let decisions = match &item.kind {
                        RequestKind::Permission { .. }
                        | RequestKind::Guardrail
                        | RequestKind::Review(
                            ReviewKind::Permission { .. } | ReviewKind::Guardrail,
                        ) => allow_decisions(&item.kind),
                        RequestKind::Review(ReviewKind::Recovery) => vec![
                            (
                                "Continue",
                                Decision::Review(ReviewDecision::ContinueRecovery),
                            ),
                            ("Stop", Decision::Review(ReviewDecision::StopRecovery)),
                        ],
                        _ => vec![],
                    };
                    card = card.child(decision_action_buttons(
                        &key,
                        decisions,
                        palette,
                        self.sender.clone(),
                    ));
                    container = container.child(card);
                }
                container
            }
        }

        let mut state = State {
            page: Page::Chat,
            ..State::default()
        };
        state.connection.phase = ui::ConnectionPhase::Ready {
            revision: 9,
            version: "test".into(),
            pid: 1,
        };
        state.chat.selected_session = Some("ses_root".into());
        state.chat.session = Some(ui::SessionRow {
            id: "ses_root".into(),
            title: "Root".into(),
            directory: Some("/work".into()),
            parent_id: None,
            origin: None,
            activity: 0,
            archived: false,
            removed: false,
            pinned: false,
            ordinary: true,
            status_known: true,
            running: true,
            waiting: true,
        });
        let guardrail = ui::PendingRequest {
            id: "grq_1".into(),
            owner_session_id: "ses_child".into(),
            title: "shell".into(),
            details: ui::DisplayValue::Fields(
                [
                    ("reason".into(), ui::DisplayValue::Text("Force push".into())),
                    (
                        "ruleIDs".into(),
                        ui::DisplayValue::List(vec![ui::DisplayValue::Text("force-push".into())]),
                    ),
                    ("action".into(), ui::DisplayValue::Text("shell".into())),
                    (
                        "resources".into(),
                        ui::DisplayValue::List(vec![ui::DisplayValue::Text(
                            "git push --force".into(),
                        )]),
                    ),
                ]
                .into_iter()
                .collect(),
            ),
            kind: RequestKind::Guardrail,
            created: Some(100),
        };
        let permission = ui::PendingRequest {
            id: "per_2".into(),
            owner_session_id: "ses_root".into(),
            title: "shell".into(),
            details: ui::DisplayValue::Fields(
                [
                    ("action".into(), ui::DisplayValue::Text("shell".into())),
                    (
                        "resources".into(),
                        ui::DisplayValue::List(vec![ui::DisplayValue::Text(
                            "python app.py".into(),
                        )]),
                    ),
                    (
                        "save".into(),
                        ui::DisplayValue::List(vec![ui::DisplayValue::Text("python *".into())]),
                    ),
                ]
                .into_iter()
                .collect(),
            ),
            kind: RequestKind::Permission { allow_always: true },
            created: Some(200),
        };
        state.chat.requests = Read::Ready(ui::AtRevision {
            revision: 9,
            value: vec![permission.clone(), guardrail.clone()],
        });

        let mut draft = DraftEditor::default();
        draft.edit("Keep my unsent draft".into());
        let (sender, receiver) = async_channel::unbounded();
        let (view, cx) = cx.add_window_view(move |_, _| DockFixture {
            state,
            draft,
            collapsed: None,
            sent: Vec::new(),
            sender,
        });

        let allow_once = cx
            .debug_bounds("Allow once")
            .expect("guardrail Allow once docked immediately");
        assert!(cx.debug_bounds("Deny").is_some());
        assert!(cx.debug_bounds("Allow for this Session").is_some());
        cx.simulate_click(allow_once.center(), Default::default());
        let Some(Action::Answer(answered_key, Decision::Guardrail(Allow::Once))) =
            receiver.try_recv().ok()
        else {
            panic!("expected Allow once answer for grq_1");
        };
        assert_eq!(answered_key.id, "grq_1");

        cx.update(|_, cx| {
            view.update(cx, |fixture, cx| {
                fixture.sent.push(answered_key);
                fixture.state.chat.requests = Read::Ready(ui::AtRevision {
                    revision: 9,
                    value: vec![permission.clone()],
                });
                assert_eq!(fixture.draft.text(), "Keep my unsent draft");
                let next = next_dockable_key(&fixture.state, &fixture.sent, &[]).unwrap();
                assert_eq!(next.id, "per_2");
                fixture.collapsed = Some(next);
                cx.notify();
            });
        });

        assert!(cx.debug_bounds("Allow once").is_none());
        let reopen = cx
            .debug_bounds("reopen-decision-dock")
            .expect("collapsed pending bar visible in same slot");
        cx.simulate_click(reopen.center(), Default::default());
        let Some(Action::OpenRequest(reopened_key)) = receiver.try_recv().ok() else {
            panic!("expected reopen action for per_2");
        };
        assert_eq!(reopened_key.id, "per_2");

        cx.update(|_, cx| {
            view.update(cx, |fixture, cx| {
                fixture.collapsed = None;
                assert_eq!(fixture.draft.text(), "Keep my unsent draft");
                cx.notify();
            });
        });
        assert!(cx.debug_bounds("Allow for this Session").is_some());

        let recovery = ui::PendingRequest {
            id: "rvw_rec".into(),
            owner_session_id: "ses_child".into(),
            title: "Interrupted work".into(),
            details: ui::DisplayValue::Fields(
                [("reason".into(), ui::DisplayValue::Text("restart".into()))]
                    .into_iter()
                    .collect(),
            ),
            kind: RequestKind::Review(ReviewKind::Recovery),
            created: Some(300),
        };
        cx.update(|_, cx| {
            view.update(cx, |fixture, cx| {
                fixture.state.chat.requests = Read::Ready(ui::AtRevision {
                    revision: 9,
                    value: vec![recovery],
                });
                cx.notify();
            });
        });
        assert!(cx.debug_bounds("Continue").is_some());
        assert!(cx.debug_bounds("Stop").is_some());
    }

    #[test]
    fn next_dockable_key_skips_restart_recovery_child_question_and_targets_recovery_review() {
        let mut state = State {
            page: Page::Chat,
            ..State::default()
        };
        state.connection.phase = ui::ConnectionPhase::Ready {
            revision: 3,
            version: "test".into(),
            pid: 1,
        };
        state.chat.selected_session = Some("ses_root".into());
        let recovery_child = ui::PendingRequest {
            id: "q_rec".into(),
            owner_session_id: "ses_child".into(),
            title: "worker".into(),
            details: ui::DisplayValue::Text(
                "The service restarted while these tool calls were running: shell. Their effects are unknown and they were not retried. Await a Continue or Stop decision through the review box."
                    .into(),
            ),
            kind: RequestKind::ChildQuestion {
                parent_id: "ses_root".into(),
            },
            created: Some(10),
        };
        let recovery_review = ui::PendingRequest {
            id: "rvw_rec".into(),
            owner_session_id: "ses_child".into(),
            title: "Interrupted work".into(),
            details: ui::DisplayValue::Fields(
                [("reason".into(), ui::DisplayValue::Text("restart".into()))]
                    .into_iter()
                    .collect(),
            ),
            kind: RequestKind::Review(ReviewKind::Recovery),
            created: Some(20),
        };
        state.chat.requests = Read::Ready(ui::AtRevision {
            revision: 3,
            value: vec![recovery_child.clone()],
        });
        assert_eq!(next_dockable_key(&state, &[], &[]), None);

        state.chat.requests = Read::Ready(ui::AtRevision {
            revision: 3,
            value: vec![recovery_child, recovery_review.clone()],
        });
        let next = next_dockable_key(&state, &[], &[]).expect("recovery review docks");
        assert_eq!(next, RequestKey::new(3, &recovery_review));
    }

    #[test]
    fn request_key_for_screen_routes_89_through_93_and_respects_suppression_and_sent() {
        let mut state = State::default();
        state.connection.phase = ui::ConnectionPhase::Ready {
            revision: 7,
            version: "test".into(),
            pid: 1,
        };
        let req = |id: &str, owner: &str, title: &str, kind: RequestKind, created: u64| {
            ui::PendingRequest {
                id: id.into(),
                owner_session_id: owner.into(),
                title: title.into(),
                details: ui::DisplayValue::Text(String::new()),
                kind,
                created: Some(created),
            }
        };
        let question = req(
            "q_1",
            "ses_a",
            "Pick one",
            RequestKind::Question(Vec::new()),
            10,
        );
        let form = req(
            "f_1",
            "ses_a",
            "Fill details",
            RequestKind::Review(ReviewKind::Form(Vec::new())),
            20,
        );
        let guardrail = req("g_1", "ses_a", "Guardrail", RequestKind::Guardrail, 30);
        let permission = req(
            "p_1",
            "ses_a",
            "Access",
            RequestKind::Review(ReviewKind::Permission { allow_always: true }),
            40,
        );
        let recovery_child = ui::PendingRequest {
            id: "cq_rec".into(),
            owner_session_id: "ses_child".into(),
            title: "Interrupted tool".into(),
            details: ui::DisplayValue::Text(
                "The service restarted while these tool calls were running: shell. Their effects are unknown and they were not retried. Await a Continue or Stop decision through the review box."
                    .into(),
            ),
            kind: RequestKind::ChildQuestion {
                parent_id: "ses_a".into(),
            },
            created: Some(5),
        };
        let recovery = req(
            "r_1",
            "ses_child",
            "Interrupted work",
            RequestKind::Review(ReviewKind::Recovery),
            50,
        );
        state.chat.requests = Read::Ready(ui::AtRevision {
            revision: 7,
            value: vec![
                recovery_child,
                question.clone(),
                form.clone(),
                guardrail.clone(),
                permission.clone(),
                recovery.clone(),
            ],
        });

        assert_eq!(
            request_key_for_screen(&state, &[], &[], 89),
            Some((RequestKey::new(7, &question), false))
        );
        assert_eq!(
            request_key_for_screen(&state, &[], &[], 90),
            Some((RequestKey::new(7, &form), true))
        );
        assert_eq!(
            request_key_for_screen(&state, &[], &[], 91),
            Some((RequestKey::new(7, &guardrail), false))
        );
        assert_eq!(
            request_key_for_screen(&state, &[], &[], 92),
            Some((RequestKey::new(7, &permission), true))
        );
        assert_eq!(
            request_key_for_screen(&state, &[], &[], 93),
            Some((RequestKey::new(7, &recovery), true))
        );
        assert_eq!(request_key_for_screen(&state, &[], &[], 94), None);

        let sent_q = RequestKey::new(7, &question);
        assert_eq!(request_key_for_screen(&state, &[sent_q], &[], 89), None);
    }

    fn forms(screen: usize) -> Option<String> {
        let mut state = State::default();
        state.connection.phase = ui::ConnectionPhase::Ready {
            revision: 7,
            version: "test".into(),
            pid: 1,
        };
        let form = |id: &str, details: ui::DisplayValue, created: u64| ui::PendingRequest {
            id: id.into(),
            owner_session_id: "ses_a".into(),
            title: "Questions".into(),
            details,
            kind: RequestKind::Form(Vec::new()),
            created: Some(created),
        };
        let question = ui::DisplayValue::Fields(
            [("kind".into(), ui::DisplayValue::Text("question".into()))]
                .into_iter()
                .collect(),
        );
        state.chat.requests = Read::Ready(ui::AtRevision {
            revision: 7,
            value: vec![
                form("frm_question", question, 10),
                form("frm_structured", ui::DisplayValue::Empty, 20),
            ],
        });
        request_key_for_screen(&state, &[], &[], screen).map(|(key, _)| key.id)
    }

    #[test]
    fn a_question_form_opens_on_the_question_screen() {
        assert_eq!(forms(89).as_deref(), Some("frm_question"));
    }

    #[test]
    fn a_structured_form_opens_on_the_structured_screen() {
        assert_eq!(forms(90).as_deref(), Some("frm_structured"));
    }

    fn submitted_form() -> RequestEditor {
        let item = ui::PendingRequest {
            id: "frm_1".into(),
            owner_session_id: "ses_a".into(),
            title: "Release".into(),
            details: ui::DisplayValue::Empty,
            kind: RequestKind::Form(Vec::new()),
            created: None,
        };
        RequestEditor {
            key: RequestKey::new(7, &item),
            item,
            values: HashMap::from([(0, AnswerValue::Text("1.2".into()))]),
            typed: HashMap::new(),
            opener: None,
            prior_pane: Pane::Transcript,
            child_failure: None,
            inline_question: false,
            docked: false,
            field_index: 0,
            review_status: Some("Submitting decision\u{2026}".into()),
            review_sent: true,
            inspector: false,
            review_scope: None,
        }
    }

    #[test]
    fn a_refused_form_keeps_its_values_and_unlocks_with_the_reason() {
        let mut editor = submitted_form();
        editor.answer_failed(&crate::workspace::WorkspaceError::Refused(
            "Missing required form field".into(),
        ));
        assert!(!editor.review_sent);
        assert_eq!(
            editor.review_status.as_deref(),
            Some("Not sent: Missing required form field")
        );
        assert_eq!(
            editor.values.get(&0),
            Some(&AnswerValue::Text("1.2".into()))
        );
    }

    #[test]
    fn a_refusal_that_names_a_field_marks_that_field_with_the_reason() {
        let field = |key: &str| ui::FormField {
            key: key.into(),
            title: key.into(),
            description: None,
            required: true,
            when: Vec::new(),
            kind: FieldKind::Text,
        };
        let fields = [field("version"), field("app: version"), field("notes")];
        assert_eq!(
            refused_field("Not sent: Form field is too short: version", &fields),
            Some((0, "Form field is too short"))
        );
        assert_eq!(
            refused_field(
                "Not sent: Missing required form field: app: version",
                &fields
            ),
            Some((1, "Missing required form field"))
        );
        assert_eq!(refused_field("Submitting decision\u{2026}", &fields), None);
        assert_eq!(refused_field("Not sent: Form is closed", &fields), None);
    }

    #[test]
    fn a_lost_reply_stays_locked() {
        let mut editor = submitted_form();
        editor.answer_failed(&crate::workspace::WorkspaceError::NotConfirmed(
            "Reply lost.",
        ));
        assert!(editor.review_sent);
    }

    fn asked(id: &str, question: &str) -> ui::PendingRequest {
        ui::PendingRequest {
            id: id.into(),
            owner_session_id: "ses_a".into(),
            title: question.into(),
            details: ui::DisplayValue::Empty,
            kind: RequestKind::Form(vec![ui::FormField {
                key: "channel".into(),
                title: question.into(),
                description: None,
                required: true,
                when: Vec::new(),
                kind: FieldKind::Text,
            }]),
            created: None,
        }
    }

    fn child_asked(id: &str) -> ui::PendingRequest {
        ui::PendingRequest {
            kind: RequestKind::ChildQuestion {
                parent_id: "ses_a".into(),
            },
            ..asked(id, "Which region goes first?")
        }
    }

    fn showing(session: &str, revision: u64, items: Vec<ui::PendingRequest>) -> State {
        let mut state = State::default();
        state.connection.phase = ui::ConnectionPhase::Ready {
            revision,
            version: "test".into(),
            pid: 1,
        };
        state.chat.selected_session = Some(session.into());
        state.chat.requests = Read::Ready(ui::AtRevision {
            revision,
            value: items,
        });
        state
    }

    fn answered(item: &ui::PendingRequest) -> (KeptAnswers, AnswerParts) {
        let answer = (
            HashMap::from([(0, AnswerValue::Text("beta".into()))]),
            HashMap::from([("request-field-1".to_owned(), "after lunch".to_owned())]),
        );
        let mut kept = KeptAnswers::default();
        kept.keep(
            &showing("ses_a", 7, vec![item.clone()]),
            item,
            &answer.0,
            &answer.1,
        );
        (kept, answer)
    }

    #[test]
    fn a_ticked_and_typed_answer_comes_back_after_a_reconnect() {
        let question = asked("frm_1", "Channel");
        let (mut kept, answer) = answered(&question);
        let mut reconnecting = showing("ses_a", 7, Vec::new());
        reconnecting.connection.phase = ui::ConnectionPhase::Reconnecting;
        reconnecting.chat.requests = Read::Loading;
        kept.settle(&reconnecting);
        kept.settle(&showing("ses_a", 8, vec![question.clone()]));
        assert_eq!(kept.restore(&question), answer);
    }

    #[test]
    fn an_answer_comes_back_after_another_session_was_open() {
        let question = asked("frm_1", "Channel");
        let (mut kept, answer) = answered(&question);
        kept.settle(&showing("ses_b", 7, vec![asked("frm_2", "Rollout")]));
        kept.settle(&showing("ses_a", 7, vec![question.clone()]));
        assert_eq!(kept.restore(&question), answer);
    }

    #[test]
    fn an_answer_never_reaches_another_question() {
        let (kept, _) = answered(&asked("frm_1", "Channel"));
        let same_words = asked("frm_2", "Channel");
        let new_words = asked("frm_1", "Region");
        let other_owner = ui::PendingRequest {
            owner_session_id: "ses_c".into(),
            ..asked("frm_1", "Channel")
        };
        for other in [same_words, new_words, other_owner] {
            assert_eq!(kept.restore(&other), Default::default());
        }
    }

    #[test]
    fn an_answer_goes_once_the_question_is_answered_or_withdrawn_elsewhere() {
        let question = asked("frm_1", "Channel");
        let (mut kept, _) = answered(&question);
        kept.settle(&showing("ses_a", 8, Vec::new()));
        assert_eq!(kept.restore(&question), Default::default());

        let child = child_asked("child_1");
        let (mut kept, _) = answered(&child);
        kept.settle(&showing("ses_a", 8, vec![child_asked("child_2")]));
        assert_eq!(kept.restore(&child), Default::default());
    }

    #[test]
    fn an_answer_survives_a_list_whose_question_read_failed() {
        let child = child_asked("child_1");
        let (mut kept, answer) = answered(&child);
        kept.settle(&showing("ses_a", 8, vec![asked("frm_1", "Channel")]));
        assert_eq!(kept.restore(&child), answer);
    }

    #[test]
    fn a_sent_answer_is_offered_again_only_when_it_never_left() {
        let question = asked("frm_1", "Channel");
        let (mut kept, answer) = answered(&question);
        kept.mark_sent("ses_a", "frm_1", true);
        kept.settle(&showing("ses_a", 8, vec![question.clone()]));
        assert_eq!(kept.restore(&question), Default::default());
        kept.mark_sent("ses_a", "frm_1", false);
        assert_eq!(kept.restore(&question), answer);
    }

    #[test]
    fn a_cleared_answer_stays_cleared() {
        let question = asked("frm_1", "Channel");
        let (mut kept, _) = answered(&question);
        kept.keep(
            &showing("ses_a", 7, vec![question.clone()]),
            &question,
            &HashMap::new(),
            &HashMap::new(),
        );
        assert_eq!(kept.restore(&question), Default::default());
    }

    #[test]
    fn a_text_and_a_number_field_are_named_with_their_title_and_requirement() {
        let field = |title: &str, required, kind| ui::FormField {
            key: title.into(),
            title: title.into(),
            description: None,
            required,
            when: Vec::new(),
            kind,
        };
        assert_eq!(
            form_field_label(&field("Version", true, FieldKind::Text)),
            "Version, required"
        );
        assert_eq!(
            form_field_label(&field(
                "Retries",
                false,
                FieldKind::Number { integer: true },
            )),
            "Retries, optional"
        );
    }
}

#[cfg(test)]
mod spoken_tests {
    use super::*;
    use crate::gpui_view::spoken_log;

    #[test]
    fn a_recovery_decision_is_named_by_what_was_interrupted() {
        use gpui::{Element as _, IntoElement as _};
        let recovery = ui::PendingRequest {
            id: "rvw_rec".into(),
            owner_session_id: "ses_child".into(),
            title: "Interrupted work".into(),
            details: ui::DisplayValue::Fields(
                [
                    ("reason".into(), ui::DisplayValue::Text("restart".into())),
                    ("tools".into(), ui::DisplayValue::Text("shell".into())),
                ]
                .into_iter()
                .collect(),
            ),
            kind: RequestKind::Review(ReviewKind::Recovery),
            created: None,
        };
        let group = request_group(div(), &recovery).into_element();
        let mut node = gpui::accesskit::Node::new(Role::Group);
        group.write_a11y_info(&mut node);
        let label = node.label().unwrap_or_default();
        assert!(label.contains("Reason: restart"), "{label}");
        assert!(label.contains("Tools: shell"), "{label}");
        assert!(!label.contains("Session: ses_child"), "{label}");
    }

    #[test]
    fn a_conditional_form_field_note_is_heard() {
        spoken_log::take();
        let _note = conditional_note();
        assert_eq!(
            spoken_log::names(),
            ["This field applies only when the preceding answers match its conditions."]
        );
    }
}
