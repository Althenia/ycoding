use crate::ui::{
    Allow, Answer, AnswerValue, AtRevision, Connection, ConnectionPhase, Decision, DisplayValue,
    Draft, DraftIds, DraftTarget, FieldKind, FormAnswer, FormField, GuardrailRecovery, Intent,
    Mode, ModelChoice, ModelItem, ModelSource, Page, PendingRequest, Read, RequestKind,
    ReviewDecision, ReviewKind, Selection, SendOutcome, Settings, State,
};

impl PageLabel for Page {
    fn label(self) -> &'static str {
        match self {
            Self::Chat => "Chat",
            Self::Team => "Team",
            Self::Projects => "Projects",
            Self::Workspaces => "Workspaces",
            Self::Usage => "Usage",
            Self::Settings => "Settings",
        }
    }
}

pub trait PageLabel {
    fn label(self) -> &'static str;
}

pub const PAGES: [Page; 6] = [
    Page::Chat,
    Page::Team,
    Page::Projects,
    Page::Workspaces,
    Page::Usage,
    Page::Settings,
];

#[derive(Default)]
pub struct ConnectionEditor {
    pub mode: Mode,
    pub endpoint: String,
    pub changed: bool,
}

impl ConnectionEditor {
    pub fn sync(&mut self, settings: &Settings) {
        if !self.changed {
            self.mode = settings.mode;
            self.endpoint = settings
                .shared_endpoint
                .as_deref()
                .filter(|s| origin(s))
                .unwrap_or_default()
                .into();
        }
    }

    pub fn connect(&self, retry: bool) -> Result<Intent, &'static str> {
        if retry && !self.changed {
            return Ok(Intent::RetryConnection);
        }
        let selection = match self.mode {
            Mode::Own => Selection::Own,
            Mode::Shared => {
                let text = self.endpoint.trim();
                let endpoint = if text.is_empty() {
                    None
                } else if self.endpoint.len() <= 2048 && origin(text) {
                    Some(text.to_owned())
                } else {
                    return Err(
                        "Enter an HTTP(S) origin without credentials, a path, query or fragment.",
                    );
                };
                Selection::Shared { endpoint }
            }
        };
        Ok(Intent::Connect(selection))
    }
}

fn origin(text: &str) -> bool {
    let Some((scheme, host)) = text.split_once("://") else {
        return false;
    };
    let host = host.strip_suffix('/').unwrap_or(host);
    (scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https"))
        && !host.is_empty()
        && !host.contains(['@', '%', '\\', '/', '?', '#'])
        && !host.chars().any(|c| c.is_control() || c.is_whitespace())
}

pub fn connection_status(connection: &Connection) -> String {
    let backend = match connection.mode {
        Some(Mode::Own) => "Own backend",
        Some(Mode::Shared) => "Shared backend",
        None => "Backend",
    };
    match &connection.phase {
        ConnectionPhase::Idle => "Not connected. Open Settings to choose a backend.".to_owned(),
        ConnectionPhase::Connecting => format!("Connecting to {}…", backend.to_lowercase()),
        ConnectionPhase::Reconnecting => format!("Reconnecting to {}…", backend.to_lowercase()),
        ConnectionPhase::Disconnecting => "Disconnecting…".to_owned(),
        ConnectionPhase::Failed(error) => format!("{backend}: {}", safe_text(error)),
        ConnectionPhase::Ready { version, pid, .. } => {
            format!("{backend} · {} · PID {pid}", safe_text(version))
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ComposerAction {
    Send,
    Stop,
    Retry,
    Sending,
    Held,
}

#[derive(Default)]
pub struct DraftEditor {
    text: String,
    draft: Option<Draft>,
    failure: Option<String>,
    pub directory: Option<String>,
}

impl DraftEditor {
    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn edit(&mut self, text: String) {
        if !self.locked() {
            self.text = text;
        }
    }

    pub fn locked(&self) -> bool {
        self.draft.is_some()
    }

    pub fn sync(&mut self, state: &State) {
        let Some((draft, result)) = self.draft.as_ref().zip(state.send.as_ref()) else {
            return;
        };
        if state.connection.revision() != Some(draft.revision)
            || result.revision != draft.revision
            || result.attempt != draft.attempt
            || result.ids != draft.ids
        {
            return;
        }
        match &result.outcome {
            SendOutcome::Pending => self.failure = None,
            SendOutcome::Confirmed => {
                self.draft = None;
                self.failure = None;
                self.text.clear();
            }
            SendOutcome::Unconfirmed(error) => self.failure = Some(safe_text(error)),
        }
    }

    pub fn action(&self, state: &State) -> ComposerAction {
        if let Some(draft) = &self.draft {
            if state.connection.revision().is_none()
                && matches!(
                    state.connection.phase,
                    ConnectionPhase::Connecting | ConnectionPhase::Reconnecting
                )
            {
                return ComposerAction::Held;
            }
            if state.connection.revision() != Some(draft.revision) {
                return ComposerAction::Held;
            }
            if self.failure.is_some() {
                let session = state
                    .chat
                    .session
                    .as_ref()
                    .map(|session| session.id.as_str());
                if session == Some(draft.ids.session_id.as_str())
                    || (session.is_none() && matches!(draft.target, DraftTarget::New { .. }))
                {
                    return ComposerAction::Retry;
                }
                return ComposerAction::Held;
            }
            return ComposerAction::Sending;
        }
        if state.chat.session.as_ref().is_some_and(|s| s.running)
            && state.connection.revision().is_some()
        {
            return ComposerAction::Stop;
        }
        ComposerAction::Send
    }

    pub fn send(&mut self, state: &State, ids: impl FnOnce() -> DraftIds) -> Option<Intent> {
        let revision = state.connection.revision()?;
        let draft = match self.action(state) {
            ComposerAction::Retry => {
                let mut draft = self.draft.clone()?;
                draft.attempt = draft.attempt.checked_add(1)?;
                draft
            }
            ComposerAction::Send if !self.text.trim().is_empty() => {
                let mut ids = ids();
                let target = if let Some(session) = &state.chat.session {
                    ids.session_id.clone_from(&session.id);
                    DraftTarget::Existing
                } else {
                    let directory = self.directory.as_ref().filter(|path| {
                        visible(&state.chat.directories, Some(revision))
                            .is_some_and(|list| list.iter().any(|item| &item.path == *path))
                    });
                    if self.directory.is_some() && directory.is_none() {
                        return None;
                    }
                    DraftTarget::New {
                        directory: directory.cloned(),
                    }
                };
                Draft {
                    revision,
                    attempt: 1,
                    ids,
                    target,
                    text: self.text.clone(),
                }
            }
            _ => return None,
        };
        self.failure = None;
        self.draft = Some(draft.clone());
        Some(Intent::Send(draft))
    }

    pub fn not_sent(&mut self, reason: &str) {
        if self.draft.is_some() {
            self.failure = Some(safe_text(reason));
        }
    }

    pub fn notice(&self, state: &State) -> Option<&str> {
        if self.action(state) == ComposerAction::Held {
            return Some(
                "Draft kept. It can only be retried in its original Session and connection.",
            );
        }
        self.failure.as_deref()
    }
}

pub fn visible<T>(read: &Read<AtRevision<T>>, revision: Option<u64>) -> Option<&T> {
    match read {
        Read::Ready(data) if Some(data.revision) == revision => Some(&data.value),
        _ => None,
    }
}

pub fn unavailable<T>(read: &Read<AtRevision<T>>, item: &str) -> String {
    match read {
        Read::Loading => format!("Loading {item}…"),
        Read::Failed(error) => format!("Could not load {item}: {}", safe_text(error)),
        _ => format!("{item} is unavailable. Refresh when connected."),
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RequestKey {
    pub revision: u64,
    pub owner_session_id: String,
    pub id: String,
}

impl RequestKey {
    pub fn new(revision: u64, item: &PendingRequest) -> Self {
        Self {
            revision,
            owner_session_id: item.owner_session_id.clone(),
            id: item.id.clone(),
        }
    }

    pub fn current<'a>(&self, state: &'a State) -> Option<&'a PendingRequest> {
        let revision = state.connection.revision();
        if revision != Some(self.revision) {
            return None;
        }
        visible(&state.chat.requests, revision)?
            .iter()
            .find(|item| item.id == self.id && item.owner_session_id == self.owner_session_id)
    }
}

pub fn decide(state: &State, key: &RequestKey, decision: Decision) -> Option<Intent> {
    let kind = &key.current(state)?.kind;
    let mut decision = decision;
    use Decision as D;
    use ReviewDecision as R;
    use ReviewKind as K;
    let allowed = match (kind, &mut decision) {
        (RequestKind::Permission { allow_always }, D::Permission { reply, .. })
        | (RequestKind::Guardrail { allow_always }, D::Guardrail(reply))
        | (RequestKind::Review(K::Permission { allow_always }), D::Review(R::Permission(reply)))
        | (RequestKind::Review(K::Guardrail { allow_always }), D::Review(R::Guardrail(reply))) => {
            *reply != Allow::Always || *allow_always
        }
        (RequestKind::Form(fields), D::Form(answer))
        | (RequestKind::Review(K::Form(fields)), D::Review(R::Form(answer))) => {
            form(fields, answer)
        }
        (RequestKind::Question(questions), D::Question(answers))
        | (RequestKind::Review(K::Question(questions)), D::Review(R::Question(answers))) => {
            questions.len() == answers.len()
                && questions.iter().zip(answers).all(|(question, choices)| {
                    !choices.is_empty()
                        && (question.multiple || choices.len() == 1)
                        && choices.iter().all(|choice| {
                            question.custom
                                || question.choices.iter().any(|item| item.value == *choice)
                        })
                })
        }
        (RequestKind::Review(K::SubagentQuestion), D::Review(R::SubagentQuestion(text))) => {
            !text.trim().is_empty()
        }
        (RequestKind::Form(_), D::CancelForm)
        | (RequestKind::Question(_), D::RejectQuestion)
        | (RequestKind::Review(K::Form(_) | K::Question(_)), D::Review(R::DismissQuestion))
        | (RequestKind::Review(K::SubagentQuestion), D::Review(R::DismissSubagentQuestion))
        | (RequestKind::Review(K::Recovery), D::Review(R::ContinueRecovery | R::StopRecovery)) => {
            true
        }
        _ => false,
    };
    allowed.then(|| {
        Intent::Answer(Answer {
            revision: key.revision,
            owner_session_id: key.owner_session_id.clone(),
            request_id: key.id.clone(),
            decision,
        })
    })
}

pub fn recover_guardrail(
    state: &State,
    key: &RequestKey,
    action: GuardrailRecovery,
) -> Option<Intent> {
    matches!(key.current(state)?.kind, RequestKind::Guardrail { .. }).then(|| {
        Intent::RecoverGuardrail {
            revision: key.revision,
            owner_session_id: key.owner_session_id.clone(),
            request_id: key.id.clone(),
            action,
        }
    })
}

pub fn variants(item: &ModelItem, profile: Option<&str>) -> Option<Vec<String>> {
    let mut variants = item.variants.clone();
    if let Some(profile) = profile {
        for variant in &item.profiles.iter().find(|p| p.name == profile)?.variants {
            if !variants.contains(variant) {
                variants.push(variant.clone());
            }
        }
    } else if !item.enabled {
        return None;
    }
    Some(variants)
}

pub fn switch_model(
    state: &State,
    revision: u64,
    session_id: &str,
    choice: ModelChoice,
) -> Option<Intent> {
    let current = state.connection.revision();
    let catalog = visible(&state.models, current)?;
    let session = state.chat.session.as_ref()?;
    if current != Some(revision)
        || catalog.running
        || session.running
        || session.id != session_id
        || catalog.source != ModelSource::Session(session_id.into())
    {
        return None;
    }
    let item = catalog
        .items
        .iter()
        .find(|item| item.identity == choice.identity)?;
    let variants = variants(item, choice.profile.as_deref())?;
    if choice
        .variant
        .as_ref()
        .is_some_and(|variant| !variants.contains(variant))
    {
        return None;
    }
    Some(Intent::SwitchModel {
        revision,
        session_id: session_id.into(),
        choice,
    })
}

fn form(fields: &[FormField], answer: &mut FormAnswer) -> bool {
    let mut active = FormAnswer::new();
    for field in fields {
        if !field.when.iter().all(|rule| {
            active.get(&rule.key).is_some_and(|actual| {
                let matched = match (actual, &rule.value) {
                    (AnswerValue::Choices(values), AnswerValue::Text(value)) => {
                        values.contains(value)
                    }
                    _ => actual == &rule.value,
                };
                matched == rule.equals
            })
        }) {
            answer.remove(&field.key);
            continue;
        }
        let Some(value) = answer.get(&field.key) else {
            if field.required || matches!(field.kind, FieldKind::External) {
                return false;
            }
            continue;
        };
        let valid = match (&field.kind, value) {
            (FieldKind::Text, AnswerValue::Text(text)) => !field.required || !text.is_empty(),
            (FieldKind::Boolean, AnswerValue::Boolean(_))
            | (FieldKind::External, AnswerValue::Boolean(true)) => true,
            (FieldKind::Number { integer }, AnswerValue::Number(number)) => {
                number.is_finite() && (!integer || number.fract() == 0.0)
            }
            (
                FieldKind::Choice {
                    options,
                    multiple: false,
                    custom,
                },
                AnswerValue::Text(text),
            ) => *custom || options.iter().any(|choice| choice.value == *text),
            (
                FieldKind::Choice {
                    options,
                    multiple: true,
                    custom,
                },
                AnswerValue::Choices(items),
            ) => {
                (!field.required || !items.is_empty())
                    && items
                        .iter()
                        .all(|item| *custom || options.iter().any(|option| option.value == *item))
            }
            _ => false,
        };
        if !valid {
            return false;
        }
        active.insert(field.key.clone(), value.clone());
    }
    active.len() == answer.len()
}

fn sensitive(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "auth"
            | "password"
            | "authorization"
            | "headers"
            | "environment"
            | "token"
            | "accesstoken"
            | "access_token"
            | "refreshtoken"
            | "refresh_token"
            | "apikey"
            | "api_key"
            | "credential"
            | "credentials"
            | "client_secret"
            | "secret"
            | "key"
            | "config"
            | "configuration"
            | "settings"
            | "metadata"
    )
}

pub fn display(value: &DisplayValue) -> String {
    fn write(value: &DisplayValue, indent: usize, result: &mut String) {
        match value {
            DisplayValue::Empty => (),
            DisplayValue::Text(text) => result.push_str(&safe_text(text)),
            DisplayValue::Flag(value) => result.push_str(if *value { "Yes" } else { "No" }),
            DisplayValue::Number(value) => result.push_str(&value.to_string()),
            DisplayValue::List(items) => {
                for (i, item) in items.iter().enumerate() {
                    if i != 0 {
                        result.push('\n');
                        result.push_str(&"  ".repeat(indent));
                    }
                    write(item, indent + 1, result);
                }
            }
            DisplayValue::Fields(fields) => {
                for (i, (key, value)) in
                    fields.iter().filter(|(key, _)| !sensitive(key)).enumerate()
                {
                    if i != 0 {
                        result.push('\n');
                        result.push_str(&"  ".repeat(indent));
                    }
                    result.push_str(&safe_text(key));
                    if matches!(value, DisplayValue::Fields(_) | DisplayValue::List(_)) {
                        result.push('\n');
                        result.push_str(&"  ".repeat(indent + 1));
                    } else {
                        result.push_str(": ");
                    }
                    write(value, indent + 1, result);
                }
            }
        }
    }
    let mut result = String::new();
    write(value, 0, &mut result);
    result
}

pub fn safe_text(text: &str) -> String {
    let mut remainder = text;
    let mut result = String::with_capacity(text.len());
    while let Some(start) = remainder.find(|c: char| c.is_ascii_alphabetic() || c == '_') {
        result.push_str(&remainder[..start]);
        remainder = &remainder[start..];
        let end = remainder
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .unwrap_or(remainder.len());
        let (word, tail) = remainder.split_at(end);
        result.push_str(word);
        remainder = tail;
        let spaces = |c: char| c == ' ' || c == '\t';
        let mut field = tail
            .trim_start_matches(['\'', '"'])
            .trim_start_matches(spaces);
        let has_separator = field.starts_with([':', '=']);
        if has_separator {
            field = field[1..].trim_start_matches(spaces);
        }
        let scheme = (word.eq_ignore_ascii_case("bearer") || word.eq_ignore_ascii_case("basic"))
            && tail.starts_with(spaces);
        if !(scheme || (has_separator && sensitive(word))) {
            continue;
        }
        if scheme {
            field = tail.trim_start_matches(spaces);
        }
        if field.is_empty() || field.starts_with(['\r', '\n']) {
            continue;
        }
        result.push_str(&tail[..tail.len() - field.len()]);
        if let Some(quote) = field.chars().next().filter(|c| matches!(c, '\'' | '"')) {
            let mut escaped = false;
            let end = field[1..].char_indices().find_map(|(index, c)| {
                if c == quote && !escaped {
                    return Some(index + 1);
                }
                escaped = c == '\\' && !escaped;
                None
            });
            result.push(quote);
            result.push_str("[REDACTED]");
            remainder = end.map_or("", |end| &field[end..]);
        } else {
            if has_separator
                && let Some((prefix, credential)) = field.split_once(spaces)
                && (prefix.eq_ignore_ascii_case("bearer") || prefix.eq_ignore_ascii_case("basic"))
            {
                field = credential.trim_start_matches(spaces);
            }
            let end = field
                .find(|c: char| {
                    c.is_whitespace() || matches!(c, ',' | ';' | '}' | ']' | '\'' | '"')
                })
                .unwrap_or(field.len());
            result.push_str("[REDACTED]");
            remainder = &field[end..];
        }
    }
    result.push_str(remainder);
    result
        .chars()
        .filter(|c| {
            (!c.is_control() || matches!(c, '\n' | '\t'))
                && !matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
        .collect()
}
