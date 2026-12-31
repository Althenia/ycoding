use serde_json::{Value, json};

use crate::slash::MentionPick;

pub const LIMIT: usize = 50;
pub const TITLE: &str = "Prompt stashes";
pub const INTRO: &str = "Drafts and their file and agent attachments are saved on this Mac.";
pub const EMPTY: &str = "No saved drafts.";
pub const NOT_SAVED: &str = "The draft was not saved; it remains in the composer.";
pub const NOT_READ: &str = "Saved drafts could not be read.";
pub const NOT_RESTORED: &str = "The saved draft could not be restored.";
pub const NOT_DELETED: &str = "The saved draft could not be deleted.";
pub const REPLACE: &str =
    "Replace the current composer draft and attachments with this saved draft?";
pub const DELETE: &str = "Delete this saved draft and its attachments?";

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Stash {
    pub id: String,
    pub text: String,
    pub directory: Option<String>,
    pub created_at: u64,
    pub picks: Vec<MentionPick>,
    pub pastes: Vec<crate::paste::PastedText>,
}

impl Stash {
    pub fn detail(&self) -> String {
        format!(
            "{} · {}",
            self.directory.as_deref().unwrap_or("Standalone"),
            self.created_at
        )
    }
}

pub fn parse(value: Option<&Value>) -> Vec<Stash> {
    let Some(Value::Array(items)) = value else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|item| {
            let text = item.get("text")?.as_str()?;
            let created_at = item.get("createdAt")?.as_u64()?;
            let id = item.get("id")?.as_str()?;
            (!text.is_empty()).then(|| Stash {
                id: id.into(),
                text: text.into(),
                directory: item
                    .get("directory")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                created_at,
                pastes: item
                    .get("pasted")
                    .and_then(|value| serde_json::from_value(value.clone()).ok())
                    .map_or_else(Vec::new, |pastes: Vec<_>| crate::paste::live(text, &pastes)),
                picks: item
                    .get("picks")
                    .and_then(Value::as_array)
                    .map(|picks| {
                        picks
                            .iter()
                            .filter_map(|pick| parse_pick(pick, text))
                            .collect()
                    })
                    .unwrap_or_default(),
            })
        })
        .take(LIMIT)
        .collect()
}

fn parse_pick(value: &Value, text: &str) -> Option<MentionPick> {
    let display = value.get("display")?.as_str()?;
    if display.is_empty() || !text.contains(display) {
        return None;
    }
    let field = |key| {
        value
            .get(key)
            .and_then(Value::as_str)
            .filter(|field| !field.is_empty())
            .map(str::to_owned)
    };
    match value.get("kind")?.as_str()? {
        "file" => Some(MentionPick::File {
            display: display.into(),
            uri: field("uri").filter(|uri| uri.starts_with("file://"))?,
        }),
        "agent" => Some(MentionPick::Agent {
            display: display.into(),
            name: field("name")?,
        }),
        _ => None,
    }
}

fn pick_json(pick: &MentionPick) -> Option<Value> {
    Some(match pick {
        MentionPick::Image { .. } => return None,
        MentionPick::File { display, uri } => {
            json!({"kind": "file", "display": display, "uri": uri})
        }
        MentionPick::Agent { display, name } => {
            json!({"kind": "agent", "display": display, "name": name})
        }
    })
}

pub fn to_json(entries: &[Stash]) -> Value {
    Value::Array(
        entries
            .iter()
            .map(|entry| {
                let mut value =
                    json!({"id": entry.id, "text": entry.text, "createdAt": entry.created_at});
                if let Some(directory) = &entry.directory {
                    value["directory"] = json!(directory);
                }
                if !entry.picks.is_empty() {
                    value["picks"] = entry.picks.iter().filter_map(pick_json).collect();
                }
                if !entry.pastes.is_empty() {
                    value["pasted"] = json!(entry.pastes);
                }
                value
            })
            .collect(),
    )
}

pub fn occupied(draft: &str) -> bool {
    !draft.trim().is_empty()
}

pub fn push(entries: &[Stash], entry: Stash) -> Vec<Stash> {
    std::iter::once(entry.clone())
        .chain(entries.iter().filter(|item| item.id != entry.id).cloned())
        .take(LIMIT)
        .collect()
}

pub fn toggle(
    entries: &[Stash],
    draft: &str,
    picks: &[MentionPick],
    pastes: &[crate::paste::PastedText],
    directory: Option<String>,
    id: String,
    now: u64,
) -> (Vec<Stash>, Option<Stash>) {
    if occupied(draft) {
        let entry = Stash {
            id,
            text: draft.into(),
            directory,
            created_at: now,
            picks: picks.to_vec(),
            pastes: crate::paste::live(draft, pastes),
        };
        return (push(entries, entry), None);
    }
    match entries.first() {
        Some(newest) => remove(entries, &newest.id),
        None => (Vec::new(), None),
    }
}

pub fn remove(entries: &[Stash], id: &str) -> (Vec<Stash>, Option<Stash>) {
    let found = entries.iter().find(|item| item.id == id).cloned();
    (
        entries
            .iter()
            .filter(|item| item.id != id)
            .cloned()
            .collect(),
        found,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(id: &str) -> Stash {
        Stash {
            id: id.into(),
            text: format!("draft {id}"),
            directory: None,
            created_at: 1,
            pastes: Vec::new(),
            picks: Vec::new(),
        }
    }

    #[test]
    fn parse_drops_invalid_entries_and_round_trips() {
        let value = json!([
            {"id": "a", "text": "hello", "createdAt": 5, "directory": "/srv"},
            {"id": "b", "text": "", "createdAt": 5},
            {"id": "c", "text": "x"},
            "junk",
        ]);
        let parsed = parse(Some(&value));
        assert_eq!(
            parsed,
            vec![Stash {
                id: "a".into(),
                text: "hello".into(),
                directory: Some("/srv".into()),
                created_at: 5,
                pastes: Vec::new(),
                picks: Vec::new(),
            }]
        );
        assert_eq!(parse(Some(&to_json(&parsed))), parsed);
        assert!(parse(Some(&json!({}))).is_empty());
        assert_eq!(parsed[0].detail(), "/srv · 5");
        assert_eq!(entry("z").detail(), "Standalone · 1");
    }

    #[test]
    fn push_puts_newest_first_and_caps_the_list() {
        let many: Vec<_> = (0..LIMIT).map(|index| entry(&index.to_string())).collect();
        let next = push(&many, entry("new"));
        assert_eq!(next.len(), LIMIT);
        assert_eq!(next[0].id, "new");
        assert_eq!(next[LIMIT - 1].id, (LIMIT - 2).to_string());
        let again = push(&next, entry("5"));
        assert_eq!(again[0].id, "5");
        assert_eq!(again.iter().filter(|item| item.id == "5").count(), 1);
        let (rest, popped) = remove(&again, "new");
        assert_eq!(popped, Some(entry("new")));
        assert!(rest.iter().all(|item| item.id != "new"));
        assert!(!occupied("  "));
        assert!(occupied("x"));
    }

    #[test]
    fn toggle_stashes_a_draft_or_restores_the_newest() {
        let (saved, restored) = toggle(&[], "hello", &[], &[], Some("/srv".into()), "a".into(), 9);
        assert_eq!(restored, None);
        assert_eq!(saved[0].text, "hello");
        assert_eq!(saved[0].directory.as_deref(), Some("/srv"));
        let (saved, _) = toggle(&saved, "second", &[], &[], None, "b".into(), 10);
        assert_eq!(saved[0].id, "b");
        let (rest, restored) = toggle(&saved, "  ", &[], &[], None, "c".into(), 11);
        assert_eq!(restored.unwrap().text, "second");
        assert_eq!(rest.len(), 1);
        assert_eq!(
            toggle(&[], "", &[], &[], None, "d".into(), 1),
            (Vec::new(), None)
        );
    }

    #[test]
    fn picks_round_trip_and_invalid_stored_picks_are_dropped() {
        let file = MentionPick::File {
            display: "@src/main.rs".into(),
            uri: "file:///work/src/main.rs".into(),
        };
        let agent = MentionPick::Agent {
            display: "@review".into(),
            name: "review".into(),
        };
        let text = "Ask @review about @src/main.rs";
        let (saved, _) = toggle(
            &[],
            text,
            &[file.clone(), agent.clone()],
            &[],
            None,
            "a".into(),
            1,
        );
        let stored = to_json(&saved);
        assert_eq!(
            stored[0]["picks"],
            json!([
                {"kind": "file", "display": "@src/main.rs", "uri": "file:///work/src/main.rs"},
                {"kind": "agent", "display": "@review", "name": "review"},
            ])
        );
        assert_eq!(parse(Some(&stored)), saved);
        assert!(to_json(&[entry("b")])[0].get("picks").is_none());
        let value = json!([
            {"id": "a", "text": text, "createdAt": 1, "picks": [
                {"kind": "file", "display": "@src/main.rs", "uri": "file:///work/src/main.rs"},
                {"kind": "file", "display": "@src/main.rs", "uri": "https://example.test/main.rs"},
                {"kind": "file", "display": "@src/main.rs"},
                {"kind": "agent", "display": "@review", "name": ""},
                {"kind": "agent", "display": "@absent", "name": "absent"},
                {"kind": "agent", "display": "", "name": "review"},
                {"kind": "skill", "display": "@review", "name": "review"},
                {"display": "@review", "name": "review"},
                {"kind": "agent", "display": "@review", "name": "review"},
                "junk",
            ]},
            {"id": "b", "text": text, "createdAt": 1, "picks": "junk"},
        ]);
        let parsed = parse(Some(&value));
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].picks, [file, agent]);
        assert!(parsed[1].picks.is_empty());
    }
}
