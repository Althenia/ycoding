//! Persistent effort: developer messages rebuilt from retained history, so a request only
//! ever appends to the one before it and a restart keeps the deadline.
use std::collections::BTreeMap;
use ycoding_ai::llm;
use ycoding_schema::{JsonValue, model, session_message};

pub(crate) const VARIANT: &str = "persistent";
const SETTING: &str = "persistentMode";
const INSTRUCTIONS: &str = "Persistent mode is on for this session until a later message turns it off. Keep working until the user's goal is achieved and verified. After each result, look for the next useful step within the request and take it; the work may take many hours. Stay inside the request, your permissions and any time limit the user sets. Stop always ends the work. Never idle to fill time, and finish when nothing useful remains.";
const BUDGET: &str = "You have a 24-hour working budget, renewed every 12 hours while this mode stays on. Run `date -u` when you need to know how much time is left.";
const DEADLINE: &str = "The task deadline is {{ deadline }}.";
const ENDED: &str = "Persistent mode is off. The earlier persistent-mode instructions and deadline no longer apply.";
const BUDGET_SECONDS: i64 = 86_400;
const REFRESH_SECONDS: i64 = 43_200;

pub(crate) struct Mode {
    instructions: String,
    budget: String,
    deadline: String,
    budget_seconds: i64,
    refresh_seconds: i64,
}

impl Default for Mode {
    fn default() -> Self {
        Self {
            instructions: INSTRUCTIONS.into(),
            budget: BUDGET.into(),
            deadline: DEADLINE.into(),
            budget_seconds: BUDGET_SECONDS,
            refresh_seconds: REFRESH_SECONDS,
        }
    }
}

impl Mode {
    pub(crate) fn of(info: &model::Info) -> Option<Self> {
        let variant = info
            .variants
            .iter()
            .find(|variant| variant.id.as_str() == Some(VARIANT))?;
        let catalog = variant
            .settings
            .as_ref()
            .and_then(|settings| settings.0.get(&SETTING.into()));
        let field = |name: &str| match catalog {
            Some(JsonValue::Object(fields)) => fields.get(&name.into()),
            _ => None,
        };
        let text = |name: &str| match field(name) {
            Some(JsonValue::String(value)) => value
                .as_str()
                .filter(|value| !value.trim().is_empty())
                .map(str::to_owned),
            _ => None,
        };
        let seconds = |name: &str| match field(name) {
            Some(JsonValue::Number(value)) if *value >= 1.0 => Some(*value as i64),
            _ => None,
        };
        let fallback = Self::default();
        Some(Self {
            instructions: text("instructions").unwrap_or(fallback.instructions),
            budget: text("budgetInstructions").unwrap_or(fallback.budget),
            deadline: text("deadlineTemplate").unwrap_or(fallback.deadline),
            budget_seconds: seconds("budgetSeconds").unwrap_or(fallback.budget_seconds),
            refresh_seconds: seconds("refreshSeconds").unwrap_or(fallback.refresh_seconds),
        })
    }

    fn deadline_at(&self, now: i64) -> String {
        format!(
            "{} The current time is {}.",
            self.deadline.replace(
                "{{ deadline }}",
                &clock(now.saturating_add(self.budget_seconds.saturating_mul(1000)))
            ),
            clock(now)
        )
    }

    fn entry(&self, now: i64) -> String {
        format!(
            "<persistent_mode>\n{}\n</persistent_mode>\n\n<developer_instructions>{}</developer_instructions>\n\n{}",
            self.instructions.trim(),
            self.budget.trim(),
            self.deadline_at(now)
        )
    }

    fn renewal(&self, now: i64) -> String {
        format!(
            "<developer_instructions>{} This replaces the previous task deadline.</developer_instructions>",
            self.deadline_at(now)
        )
    }
}

fn clock(millis: i64) -> String {
    chrono::DateTime::from_timestamp_millis(millis)
        .map(|time| time.format("%Y-%m-%d %H:%M:%S UTC").to_string())
        .unwrap_or_default()
}

pub(crate) fn selected(model: &model::Ref) -> bool {
    model.variant.as_ref().and_then(|variant| variant.as_str()) == Some(VARIANT)
}

pub fn automatic(mut model: model::Ref) -> model::Ref {
    if selected(&model) {
        model.variant = None;
    }
    model
}

#[derive(Default)]
pub(crate) struct Inserted(Vec<usize>);

impl Inserted {
    pub(crate) fn input_start(&self, index: usize) -> usize {
        index + self.0.iter().filter(|boundary| **boundary < index).count()
    }
}

pub(crate) fn apply(
    request: &mut llm::Request,
    mode: &Mode,
    current: bool,
    history: &[session_message::Info],
) -> Inserted {
    let mut created = BTreeMap::new();
    let mut persistent = BTreeMap::new();
    for message in history {
        let id = message.id().as_lossless().clone();
        match message {
            session_message::Info::User(value) => {
                created.insert(id, value.time.created.epoch_millis());
            }
            session_message::Info::Synthetic(value) => {
                created.insert(id, value.time.created.epoch_millis());
            }
            session_message::Info::Assistant(value) => {
                created.insert(id.clone(), value.time.created.epoch_millis());
                persistent.insert(id, selected(&value.model));
            }
            _ => {}
        }
    }
    let end = request.messages.len();
    let mut steps = request
        .messages
        .iter()
        .enumerate()
        .filter(|(_, message)| message.role == llm::Role::Assistant)
        .filter_map(|(index, message)| Some((index, *persistent.get(message.id.as_ref()?)?)))
        .collect::<Vec<_>>();
    steps.push((end, current));
    let mut anchor: Option<i64> = None;
    let mut now: Option<i64> = None;
    let mut read = 0;
    let mut start = 0;
    let mut inserts = BTreeMap::new();
    for (index, on) in steps {
        for message in &request.messages[read..index] {
            now = now.max(message.id.as_ref().and_then(|id| created.get(id)).copied());
        }
        read = index;
        let boundary = request.messages[start.min(index)..index]
            .iter()
            .position(|message| {
                message.role == llm::Role::User
                    && !message.volatile
                    && message
                        .content
                        .iter()
                        .any(|part| !matches!(part, llm::Part::ToolResult(_)))
            })
            .map_or(index, |position| start.min(index) + position);
        let text = match (anchor, on, now) {
            (None, true, Some(now)) => {
                anchor = Some(now);
                Some(mode.entry(now))
            }
            (Some(since), true, Some(now))
                if now - since >= mode.refresh_seconds.saturating_mul(1000) =>
            {
                anchor = Some(now);
                Some(mode.renewal(now))
            }
            (Some(_), false, _) => {
                anchor = None;
                Some(format!("<persistent_mode>\n{ENDED}\n</persistent_mode>"))
            }
            _ => None,
        };
        if let Some(text) = text {
            inserts.insert(boundary, llm::Message::system(text));
        }
        start = index + 1;
    }
    if inserts.is_empty() {
        return Inserted::default();
    }
    let positions = inserts.keys().copied().collect();
    for (index, message) in std::mem::take(&mut request.messages)
        .into_iter()
        .enumerate()
    {
        request.messages.extend(inserts.remove(&index));
        request.messages.push(message);
    }
    request.messages.extend(inserts.remove(&end));
    Inserted(positions)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ycoding_schema::{DomainDecode, parse_json};

    const START: i64 = 1_798_027_200_000;
    const HOUR: i64 = 3_600_000;

    fn message(value: &str) -> session_message::Info {
        session_message::Info::decode(&parse_json(value).unwrap()).unwrap()
    }

    fn user(id: &str, at: i64) -> session_message::Info {
        message(&format!(
            r#"{{"type":"user","id":"{id}","text":"go","time":{{"created":{at}}}}}"#
        ))
    }

    fn answer(id: &str, at: i64, variant: &str) -> session_message::Info {
        message(&format!(
            r#"{{"type":"assistant","id":"{id}","agent":"build","model":{{"providerID":"openai","id":"gpt-6.3-astra","variant":"{variant}"}},"content":[],"time":{{"created":{at}}}}}"#
        ))
    }

    fn request(history: &[session_message::Info]) -> llm::Request {
        let mut request =
            llm::Request::new(ycoding_ai::route::Route::openai_responses().model("gpt-6.3-astra"));
        request.messages = history
            .iter()
            .map(|entry| {
                let mut message = if matches!(entry, session_message::Info::Assistant(_)) {
                    llm::Message::assistant(vec![llm::Part::Text("done".into())])
                } else {
                    llm::Message::user("go")
                };
                message.id = Some(entry.id().as_lossless().clone());
                message
            })
            .collect();
        request
    }

    fn assembled(history: &[session_message::Info], current: bool) -> Vec<llm::Message> {
        let mut request = request(history);
        apply(&mut request, &Mode::default(), current, history);
        request.messages
    }

    fn added(messages: &[llm::Message]) -> Vec<String> {
        messages
            .iter()
            .filter(|message| message.role == llm::Role::System)
            .map(|message| match &message.content[0] {
                llm::Part::Text(text) => format!("{:?}", text.text),
                other => panic!("unexpected {other:?}"),
            })
            .collect()
    }

    #[test]
    fn entering_adds_the_instructions_and_a_deadline_one_day_away_before_the_input() {
        let history = [user("msg_1", START)];
        let messages = assembled(&history, true);
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[0].role, llm::Role::System);
        assert_eq!(messages[1].id.as_ref().unwrap().as_str(), Some("msg_1"));
        let text = &added(&messages)[0];
        assert!(text.contains("<persistent_mode>"), "{text}");
        assert!(
            text.contains("The task deadline is 2026-12-24 12:00:00 UTC."),
            "{text}"
        );
        assert!(
            text.contains("The current time is 2026-12-23 12:00:00 UTC."),
            "{text}"
        );
        assert_eq!(assembled(&history, false).len(), 1);
    }

    #[test]
    fn renewal_and_leaving_only_append_and_a_later_rebuild_keeps_the_deadline() {
        let mut history = vec![user("msg_1", START)];
        let first = assembled(&history, true);
        history.push(answer("msg_2", START + 1_000, "persistent"));
        history.push(user("msg_3", START + HOUR));
        let second = assembled(&history, true);
        assert_eq!(second[..first.len()], first[..]);
        assert_eq!(added(&second).len(), 1);

        history.push(answer("msg_4", START + HOUR + 1_000, "persistent"));
        history.push(user("msg_5", START + 13 * HOUR));
        let renewed = assembled(&history, true);
        assert_eq!(renewed[..second.len()], second[..]);
        let text = added(&renewed);
        assert_eq!(text.len(), 2);
        assert!(
            text[1].contains("The task deadline is 2026-12-25 01:00:00 UTC."),
            "{}",
            text[1]
        );
        assert!(text[1].contains("replaces the previous task deadline"));
        assert_eq!(assembled(&history, true), renewed);

        history.push(answer("msg_6", START + 13 * HOUR + 1_000, "persistent"));
        history.push(user("msg_7", START + 14 * HOUR));
        let left = assembled(&history, false);
        assert_eq!(left[..renewed.len()], renewed[..]);
        let text = added(&left);
        assert_eq!(text.len(), 3);
        assert!(text[2].contains("Persistent mode is off"), "{}", text[2]);

        history.push(answer("msg_8", START + 14 * HOUR + 1_000, "high"));
        history.push(user("msg_9", START + 15 * HOUR));
        let later = assembled(&history, false);
        assert_eq!(later[..left.len()], left[..]);
        assert_eq!(added(&later).len(), 3);
    }

    #[test]
    fn the_continuation_start_moves_past_the_messages_added_before_it() {
        let history = [
            user("msg_1", START),
            answer("msg_2", START + 1_000, "persistent"),
            user("msg_3", START + HOUR),
        ];
        let mut request = request(&history);
        let inserted = apply(&mut request, &Mode::default(), true, &history);
        assert_eq!(inserted.input_start(0), 0);
        assert_eq!(inserted.input_start(2), 3);
    }

    #[test]
    fn nothing_chooses_persistent_automatically() {
        let persistent = model::Ref::decode(
            &parse_json(r#"{"providerID":"openai","id":"gpt-6.3-astra","variant":"persistent"}"#)
                .unwrap(),
        )
        .unwrap();
        assert_eq!(automatic(persistent.clone()).variant, None);
        let mut high = persistent;
        high.variant = Some("high".into());
        assert_eq!(automatic(high.clone()), high);
    }
}
