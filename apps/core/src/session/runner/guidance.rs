use super::{Error, Service};
use std::collections::BTreeMap;
use ycoding_ai::llm;
use ycoding_schema::{
    DomainEncode, JsonObject, JsonValue, LosslessString, session, stringify_json,
};
use ycoding_store::{Snapshot, resources, session::Document};

#[derive(Default, serde::Serialize, serde::Deserialize, PartialEq)]
struct Supplement {
    warnings: usize,
    recovery: Option<String>,
    hooks: Vec<String>,
}

#[derive(Default)]
pub(super) struct Notes {
    pub instructions: BTreeMap<i64, String>,
    supplements: BTreeMap<i64, Supplement>,
    pub changed: bool,
}

pub(in crate::session) fn supplements_key(session: &LosslessString) -> LosslessString {
    format!(
        "session-response-notes:{}",
        stringify_json(&session.encode())
    )
    .into()
}

pub(in crate::session) fn notes_key(session: &LosslessString) -> LosslessString {
    format!("session-guidance:{}", stringify_json(&session.encode())).into()
}

pub(super) fn read(
    snapshot: &Snapshot,
    session: &session::Id,
) -> Result<Notes, ycoding_store::Error> {
    let instructions = resources::get_kv(snapshot, &notes_key(session.as_lossless()))?
        .and_then(|document| serde_json::from_str(&stringify_json(document.value())).ok())
        .unwrap_or_default();
    let supplements = resources::get_kv(snapshot, &supplements_key(session.as_lossless()))?
        .and_then(|document| serde_json::from_str(&stringify_json(document.value())).ok())
        .unwrap_or_default();
    Ok(Notes {
        instructions,
        supplements,
        changed: false,
    })
}

pub(super) async fn write(
    store: &Service,
    session: &session::Id,
    notes: &Notes,
    now: i64,
) -> Result<(), Error> {
    if !notes.changed {
        return Ok(());
    }
    let key = notes_key(session.as_lossless());
    let supplements = supplements_key(session.as_lossless());
    let mut fields = JsonObject::new();
    for (anchor, text) in &notes.instructions {
        fields.insert(
            anchor.to_string().into(),
            JsonValue::String(text.as_str().into()),
        );
    }
    let document = Document::new(JsonValue::Object(fields))?;
    let extra = if notes.supplements.is_empty() {
        None
    } else {
        let data = serde_json::to_string(&notes.supplements)
            .ok()
            .and_then(|text| ycoding_schema::parse_json(&text).ok())
            .ok_or(ycoding_store::Error::Rejected(
                "Cannot encode Session response notes",
            ))?;
        Some(Document::new(data)?)
    };
    store
        .client
        .submit(move |tx| {
            resources::set_kv(tx, &key, &document, now)?;
            match extra {
                Some(extra) => resources::set_kv(tx, &supplements, &extra, now),
                None => resources::remove_kv(tx, &supplements).map(|_| ()),
            }
        })?
        .await?;
    Ok(())
}

impl Notes {
    pub fn retain(&mut self, sequences: &BTreeMap<LosslessString, i64>, covered: Option<i64>) {
        let visible = sequences
            .values()
            .copied()
            .collect::<std::collections::BTreeSet<_>>();
        let present =
            |anchor: &i64| visible.contains(anchor) && covered.is_none_or(|floor| *anchor > floor);
        let before = self.instructions.len() + self.supplements.len();
        self.instructions.retain(|anchor, _| present(anchor));
        self.supplements.retain(|anchor, _| present(anchor));
        self.changed = before != self.instructions.len() + self.supplements.len();
    }

    pub fn additions(
        &mut self,
        anchor: i64,
        hooks: Vec<Option<String>>,
        request: &mut llm::Request,
        recovery: Option<&str>,
    ) -> Vec<(i64, llm::Message)> {
        let mut added = Vec::new();
        let mut current = Vec::new();
        let mut warnings = 0;
        let mut seen = BTreeMap::new();
        let mut previous = BTreeMap::new();
        for (&at, note) in &self.supplements {
            for (order, key) in note.hooks.iter().enumerate() {
                previous.insert(key.clone(), (at, order));
            }
            for order in 0..note.warnings {
                added.push((
                    at,
                    order,
                    llm::Message::context(crate::extension::context::HOOK_FAILURE),
                ));
            }
        }
        let base = request.messages.len() - hooks.len();
        for (origin, message) in hooks.into_iter().zip(request.messages.split_off(base)) {
            let Some(origin) = origin else {
                warnings += 1;
                continue;
            };
            let digest =
                crate::session::continuation::volatile_digest(std::slice::from_ref(&message));
            let count = seen
                .entry((origin.clone(), digest.clone()))
                .or_insert(0usize);
            let key = format!("{origin}:{digest}:{count}");
            *count += 1;
            let (at, order) = previous.remove(&key).unwrap_or_else(|| {
                current.push(key);
                (
                    anchor,
                    self.supplements
                        .get(&anchor)
                        .map_or(0, |note| note.hooks.len())
                        + current.len()
                        - 1,
                )
            });
            added.push((at, order, message));
        }
        if !previous.is_empty() {
            for note in self.supplements.values_mut() {
                note.hooks.retain(|key| !previous.contains_key(key));
            }
            self.supplements.retain(|_, note| {
                note.warnings > 0 || note.recovery.is_some() || !note.hooks.is_empty()
            });
            self.changed = true;
        }
        if warnings > 0 || !current.is_empty() || recovery.is_some() {
            let note = self.supplements.entry(anchor).or_default();
            if !current.is_empty() {
                note.hooks.extend(current);
                self.changed = true;
            }
            for order in note.warnings..warnings {
                added.push((
                    anchor,
                    order,
                    llm::Message::context(crate::extension::context::HOOK_FAILURE),
                ));
                self.changed = true;
            }
            note.warnings = note.warnings.max(warnings);
            if let Some(recovery) = recovery
                && note.recovery.is_none()
            {
                note.recovery = Some(recovery.to_owned());
                self.changed = true;
            }
        }
        added.sort_by_key(|(at, order, _)| (*at, *order));
        let mut messages = added
            .into_iter()
            .map(|(at, _, message)| (at, message))
            .collect::<Vec<_>>();
        messages.extend(
            self.instructions
                .iter()
                .map(|(&at, text)| (at, instruction(request, text))),
        );
        messages
    }

    pub fn recoveries(&self, request: &llm::Request) -> impl Iterator<Item = (i64, llm::Message)> {
        self.supplements.iter().filter_map(move |(&at, extra)| {
            Some((at, instruction(request, extra.recovery.as_ref()?)))
        })
    }
}

fn instruction(request: &llm::Request, text: &str) -> llm::Message {
    let mut message = if request.model.route.protocol.id() == "anthropic-messages" {
        llm::Message::system(text)
    } else {
        llm::Message::context(text)
    };
    message.volatile = true;
    message
}

pub(super) fn insert(
    request: &mut llm::Request,
    mut additions: Vec<(i64, llm::Message)>,
    sequences: &BTreeMap<LosslessString, i64>,
    recall_after: impl Fn(&LosslessString) -> Option<i64>,
) {
    if additions.is_empty() {
        return;
    }
    additions.sort_by_key(|(anchor, _)| *anchor);
    let mut ordered = Vec::with_capacity(request.messages.len() + additions.len());
    let mut pending = std::mem::take(&mut request.messages).into_iter();
    for (anchor, note) in additions {
        let count = position(pending.as_slice(), anchor, sequences, &recall_after);
        ordered.extend(pending.by_ref().take(count));
        ordered.push(note);
    }
    ordered.extend(pending);
    request.messages = ordered;
}

pub(super) fn position(
    messages: &[llm::Message],
    anchor: i64,
    sequences: &BTreeMap<LosslessString, i64>,
    recall_after: impl Fn(&LosslessString) -> Option<i64>,
) -> usize {
    messages
        .iter()
        .position(|message| {
            message.id.as_ref().is_some_and(|id| {
                sequences.get(id).is_some_and(|seq| *seq > anchor)
                    || recall_after(id).is_some_and(|seq| seq >= anchor)
            })
        })
        .unwrap_or(messages.len())
}
