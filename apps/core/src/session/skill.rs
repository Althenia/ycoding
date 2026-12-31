use crate::resources::recall::{
    SEARCH_LIMIT, SearchControl,
    candidate::{Candidate, Method, Reason},
    search_blocking,
};
use std::{future::Future, pin::Pin};
use ycoding_schema::{JsonObject, JsonValue, LosslessString, skill};

pub type SkillsFuture<'a> =
    Pin<Box<dyn Future<Output = Result<Vec<skill::Info>, String>> + Send + 'a>>;
pub type InstructionsFuture<'a> =
    Pin<Box<dyn Future<Output = Result<LosslessString, String>> + Send + 'a>>;
pub type ActivationFuture<'a> = Pin<Box<dyn Future<Output = Option<JsonObject>> + Send + 'a>>;

pub trait Resolver: Send + Sync {
    fn list(&self) -> SkillsFuture<'_>;
    fn instructions<'a>(&'a self, info: &'a skill::Info) -> InstructionsFuture<'a>;
    fn activation_metadata<'a>(&'a self, _info: &'a skill::Info) -> ActivationFuture<'a> {
        Box::pin(async { None })
    }
    fn semantic(&self) -> Option<std::sync::Arc<crate::resources::recall::semantic::Semantic>> {
        None
    }
}

struct Activation {
    events: Vec<String>,
    commands: Vec<String>,
    paths: Vec<String>,
    keywords: Vec<String>,
}

fn workspace_relative(value: &str) -> bool {
    !value.is_empty()
        && !value.starts_with('/')
        && !value.contains(['\\', ':'])
        && !value
            .split('/')
            .any(|part| part.is_empty() || part == "." || part == "..")
}

fn activation(metadata: &JsonObject) -> Option<Activation> {
    if !matches!(metadata.get(&"activation".into()), Some(JsonValue::String(value)) if value.as_str() == Some("auto"))
    {
        return None;
    }
    if metadata.get(&"version".into()).is_some_and(|value| !matches!(value, JsonValue::String(value) if value.as_str().is_some_and(|version| !version.trim().is_empty()))) { return None; }
    let terms = |key: &str| -> Option<Vec<String>> {
        match metadata.get(&key.into()) {
            None => Some(Vec::new()),
            Some(JsonValue::String(value)) => {
                let items = value
                    .as_str()?
                    .split(',')
                    .map(str::trim)
                    .collect::<Vec<_>>();
                if items.iter().any(|item| item.is_empty()) {
                    return None;
                }
                let mut seen = std::collections::HashSet::new();
                Some(
                    items
                        .into_iter()
                        .filter(|item| seen.insert(*item))
                        .map(str::to_owned)
                        .collect(),
                )
            }
            _ => None,
        }
    };
    let events = terms("events")?;
    let commands = terms("commands")?;
    let paths = terms("paths")?;
    let keywords = terms("keywords")?;
    if events
        .iter()
        .any(|item| item.chars().any(char::is_whitespace))
        || paths.iter().any(|item| !workspace_relative(item))
    {
        return None;
    }
    Some(Activation {
        events,
        commands,
        paths,
        keywords,
    })
}

pub async fn ranked_implicit_async(
    items: Vec<(skill::Info, JsonObject)>,
    query: String,
    semantic: Option<std::sync::Arc<crate::resources::recall::semantic::Semantic>>,
) -> Vec<(usize, Candidate)> {
    let deadline = std::time::Instant::now() + SEARCH_LIMIT;
    search_blocking(deadline, move |control| {
        let refs = items
            .iter()
            .map(|(info, metadata)| (info, metadata))
            .collect::<Vec<_>>();
        ranked_implicit(&refs, &query, semantic, control)
    })
    .await
    .unwrap_or_default()
}

pub(crate) fn ranked_implicit(
    items: &[(&skill::Info, &JsonObject)],
    query: &str,
    semantic: Option<std::sync::Arc<crate::resources::recall::semantic::Semantic>>,
    control: SearchControl<'_>,
) -> Vec<(usize, Candidate)> {
    use crate::resources::recall::{
        candidate::Query,
        document::{Activation, Document, Fields, Kind, Lifecycle, Scope, Source},
        evidence::{Evidence, whole_tag, words},
        hybrid::{Calibration, Retriever},
        index::Entry,
    };
    use std::{
        collections::HashMap,
        sync::{Arc, LazyLock},
        time::Instant,
    };
    static CATALOGS: LazyLock<std::sync::Mutex<HashMap<String, Arc<Retriever>>>> =
        LazyLock::new(Default::default);
    if items.is_empty() || items.len() > 1000 || query.len() > 65536 || query.trim().is_empty() {
        return Vec::new();
    }
    let documents: Vec<Document> = items
        .iter()
        .take_while(|_| control.active())
        .map(|(info, metadata)| {
            let keywords = activation(metadata).map(|a| a.keywords).unwrap_or_default();
            let tags = match metadata.get(&"tags".into()) {
                Some(JsonValue::String(value)) => value
                    .as_str()
                    .map(|value| {
                        value
                            .split(',')
                            .map(str::trim)
                            .filter(|value| !value.is_empty())
                            .map(str::to_owned)
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default(),
                _ => Vec::new(),
            };
            let id = info.id.as_str().unwrap_or_default().to_owned();
            let name = info.name.to_utf8().unwrap_or_default();
            let description = info
                .description
                .as_ref()
                .and_then(|v| v.as_str())
                .map(crate::resources::recall::markdown::positive_description)
                .unwrap_or_default()
                .to_owned();
            let hash = ring::digest::digest(
                &ring::digest::SHA256,
                format!(
                    "{id}\0{name}\0{description}\0{}\0{}",
                    keywords.join("\0"),
                    tags.join("\0")
                )
                .as_bytes(),
            )
            .as_ref()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>();
            Document {
                source: Source {
                    path: id.clone(),
                    revision: hash.clone(),
                    content_hash: hash,
                },
                id,
                kind: Kind::Skill,
                scope: Scope::Workspace,
                fields: Fields {
                    title: name,
                    description,
                    keywords,
                    tags,
                    ..Fields::default()
                },
                lifecycle: Lifecycle {
                    activation: Some(Activation::Auto),
                    ..Lifecycle::default()
                },
            }
        })
        .collect();
    if !control.active() {
        return Vec::new();
    }
    let by_id: HashMap<&str, &Document> = documents.iter().map(|d| (d.id.as_str(), d)).collect();
    let manifest: Vec<Entry> = documents
        .iter()
        .map(|d| Entry {
            scope: d.scope,
            kind: d.kind,
            id: d.id.clone(),
            hash: d.source.content_hash.clone(),
        })
        .collect();
    let catalog = ring::digest::digest(
        &ring::digest::SHA256,
        manifest
            .iter()
            .map(|e| e.hash.as_str())
            .collect::<Vec<_>>()
            .join("\0")
            .as_bytes(),
    )
    .as_ref()
    .iter()
    .map(|b| format!("{b:02x}"))
    .collect::<String>();
    let fingerprint = semantic.as_ref().map(|model| model.cache().revision());
    let catalog = format!(
        "{catalog}:{fingerprint:?}:{:?}",
        semantic.as_ref().map(Arc::as_ptr)
    );
    let retriever = {
        let Ok(mut catalogs) = CATALOGS.lock() else {
            return Vec::new();
        };
        let retired = (catalogs.len() >= 8 && !catalogs.contains_key(&catalog))
            .then(|| catalogs.keys().min().cloned())
            .flatten()
            .and_then(|key| catalogs.remove(&key));
        let active = catalogs
            .entry(catalog)
            .or_insert_with(|| Arc::new(Retriever::open(None, semantic, Calibration::default())))
            .clone();
        drop(catalogs);
        drop(retired);
        active
    };
    let started = Instant::now();
    let sync = retriever.sync_until(
        &manifest,
        |entry| by_id.get(entry.id.as_str()).map(|d| (*d).clone()),
        control.deadline,
        Some(control),
    );
    crate::observability::retrieval::sync(started, true, sync.is_ok());
    if sync.is_err() || !control.active() {
        return Vec::new();
    }
    let ids: HashMap<&str, usize> = documents
        .iter()
        .enumerate()
        .map(|(i, d)| (d.id.as_str(), i))
        .collect();
    let started = Instant::now();
    let Some((ranked, _, plan)) = retriever.search_filtered(
        &Query {
            text: query.to_owned(),
            kinds: vec![Kind::Skill],
            implicit: true,
            limit: documents.len(),
            ..Query::default()
        },
        &Calibration::default(),
        None,
        control,
    ) else {
        return Vec::new();
    };
    crate::observability::retrieval::ranked(
        started,
        crate::observability::retrieval::Route::Skills,
        &ranked,
    );
    crate::observability::retrieval::routing(plan);
    let evidence = Evidence::new(documents.iter().take_while(|_| control.active()));
    if !control.active() {
        return Vec::new();
    }
    let words = words(query);
    let distinct = evidence.distinct_terms(&words, |_| true);
    let selected = ranked
        .candidates
        .into_iter()
        .take_while(|_| control.active())
        .filter(|candidate| {
            candidate
                .score(Method::Semantic)
                .is_some_and(|score| score.score >= f64::from(Calibration::default().cosine_floor))
                || whole_tag(candidate.reason, &words)
                || evidence.strong_for(&candidate.id, &words, &distinct)
        })
        .filter_map(|mut candidate| {
            let index = ids.get(candidate.id.as_str()).copied()?;
            if candidate.method == Method::Exact && candidate.reason != Reason::ExactTag {
                candidate.score(Method::Bm25)?;
                candidate.method = if candidate.score(Method::Rrf).is_some() {
                    Method::Rrf
                } else {
                    Method::Bm25
                };
                candidate.reason = if candidate.method == Method::Rrf {
                    Reason::Fused
                } else {
                    Reason::Lexical
                };
            }
            Some((index, candidate))
        })
        .collect();
    if control.active() {
        selected
    } else {
        Vec::new()
    }
}

#[cfg(test)]
mod relevance_tests {
    use super::*;
    use ycoding_schema::{DomainDecode, parse_json};

    fn info(id: &str) -> skill::Info {
        skill::Info::decode(&parse_json(&format!(r#"{{"id":"{id}","name":"guide","location":"/skills/{id}/SKILL.md","content":"guidance","autoinvoke":true}}"#)).unwrap()).unwrap()
    }

    #[test]
    fn bm25_abstains_on_weak_exact_and_phrase_matches_and_breaks_ties_by_id() {
        let metadata = JsonObject::decode(&parse_json(r#"{"activation":"auto","keywords":"cobalt birch alder willow maple oak pine cedar elm amber quartz violet"}"#).unwrap()).unwrap();
        let zeta = info("zeta");
        let alpha = info("alpha");
        let items = [(&zeta, &metadata), (&alpha, &metadata)];
        assert!(ranked_implicit(&items, "alpha", None, SearchControl::default()).is_empty());
        assert!(ranked_implicit(&items, "cobalt birch", None, SearchControl::default()).is_empty());
        assert!(
            ranked_implicit(&items, "unrelated query", None, SearchControl::default()).is_empty()
        );
        assert_eq!(
            ranked_implicit(
                &items,
                "cobalt birch alder willow maple oak pine cedar elm amber quartz violet",
                None,
                SearchControl::default(),
            )
            .into_iter()
            .map(|(index, _)| index)
            .collect::<Vec<_>>(),
            vec![1, 0]
        );
    }

    #[test]
    fn repeated_keyword_terms_do_not_change_implicit_scores() {
        let info = info("sample");
        let words = "cobalt birch alder willow maple oak pine cedar elm amber quartz violet";
        let metadata = |keywords: &str| {
            JsonObject::decode(
                &parse_json(&format!(
                    r#"{{"activation":"auto","keywords":"{keywords}"}}"#
                ))
                .unwrap(),
            )
            .unwrap()
        };
        let once = metadata(words);
        let repeated = metadata(&format!("{words}, {words}"));
        let first = ranked_implicit(&[(&info, &once)], words, None, SearchControl::default());
        let second = ranked_implicit(&[(&info, &repeated)], words, None, SearchControl::default());
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].0, second[0].0);
        assert_eq!(first[0].1.method, second[0].1.method);
        assert_eq!(first[0].1.reason, second[0].1.reason);
        assert_eq!(first[0].1.scores, second[0].1.scores);
    }
}

pub(crate) fn valid_automatic(metadata: &JsonObject) -> bool {
    activation(metadata).is_some()
}

pub fn triggered(metadata: &JsonObject, event: &str, command: Option<&[String]>) -> bool {
    let Some(activation) = activation(metadata) else {
        return false;
    };
    activation.events.iter().any(|item| item == event)
        || command.is_some_and(|argv| {
            activation.commands.iter().any(|pattern| {
                let prefix = pattern.split_whitespace().collect::<Vec<_>>();
                !prefix.is_empty()
                    && argv.len() >= prefix.len()
                    && prefix.iter().zip(argv).all(|(a, b)| *a == b)
            })
        })
}

pub fn path_triggered(metadata: &JsonObject, path: &str) -> bool {
    let Some(activation) = activation(metadata) else {
        return false;
    };
    if !workspace_relative(path) {
        return false;
    }
    activation
        .events
        .iter()
        .any(|event| event == "path.selected")
        || activation.paths.iter().any(|pattern| {
            let escaped = pattern.chars().fold(String::new(), |mut output, ch| {
                if (output.is_empty() && matches!(ch, '!' | '#'))
                    || matches!(
                        ch,
                        '[' | ']' | '{' | '}' | '(' | ')' | '+' | '^' | '$' | '|'
                    )
                {
                    output.push('\\');
                }
                output.push(ch);
                output
            });
            crate::platform::filesystem::glob::matches(&escaped, path).unwrap_or(false)
        })
}

pub(crate) fn in_scope(
    info: &skill::Info,
    session: &ycoding_schema::session::Info,
    config: Option<&crate::resources::config::Configuration>,
) -> bool {
    let Some(path) = info
        .location
        .as_lossless()
        .as_str()
        .and_then(|p| std::fs::canonicalize(p).ok())
    else {
        return false;
    };
    let Some(location) = session
        .location
        .directory
        .as_lossless()
        .as_str()
        .and_then(|p| std::fs::canonicalize(p).ok())
    else {
        return false;
    };
    let project = session
        .subpath
        .as_ref()
        .and_then(|subpath| subpath.as_lossless().as_str())
        .and_then(|subpath| {
            let relative = std::path::Path::new(subpath);
            if !relative
                .components()
                .all(|component| matches!(component, std::path::Component::Normal(_)))
                || !location.ends_with(relative)
            {
                return None;
            }
            let mut project = location.clone();
            for _ in relative.components() {
                project.pop();
            }
            Some(project)
        })
        .unwrap_or(location);
    if path.starts_with(project) {
        return true;
    }
    config.is_some_and(|config| {
        let roots = config.roots();
        [
            roots.home.join(".agents/skills"),
            roots.home.join(".claude/skills"),
            roots.config.join("skills"),
        ]
        .iter()
        .filter_map(|root| std::fs::canonicalize(root).ok())
        .any(|root| path.starts_with(root))
    })
}

pub async fn activate(
    store: &super::store::Service,
    session_id: &ycoding_schema::session::Id,
    fields: JsonValue,
    now: i64,
) -> Result<(), ycoding_store::Error> {
    activate_with_origin(store, session_id, fields, now, false)
        .await
        .map(|_| ())
}

pub(crate) fn automatic_key(
    session_id: &ycoding_schema::session::Id,
    message: &ycoding_schema::session_message::Id,
) -> LosslessString {
    use ycoding_schema::DomainEncode;
    format!(
        "{}{}",
        automatic_prefix(session_id),
        ycoding_schema::stringify_json(&message.encode())
    )
    .into()
}

pub(crate) fn automatic_prefix(session_id: &ycoding_schema::session::Id) -> String {
    use ycoding_schema::DomainEncode;
    format!(
        "skill-automatic:{}:",
        ycoding_schema::stringify_json(&session_id.encode())
    )
}

#[derive(Clone)]
pub(crate) struct LifecycleCue {
    key: LosslessString,
    pub(crate) event: &'static str,
    pub(crate) identity: LosslessString,
    pub(crate) explicit: Vec<skill::Id>,
}

fn cue_key(session_id: &ycoding_schema::session::Id, event: &str) -> LosslessString {
    format!("{}cue:{event}", automatic_prefix(session_id)).into()
}

pub(crate) fn mark_cue(
    tx: &mut ycoding_store::Write<'_>,
    session: &LosslessString,
    event: &'static str,
    identity: &LosslessString,
    now: i64,
) -> Result<(), ycoding_store::Error> {
    let session = ycoding_schema::session::Id::new(session.clone())
        .map_err(|_| ycoding_store::Error::Rejected("Invalid Session ID"))?;
    ycoding_store::resources::set_kv(
        tx,
        &cue_key(&session, event),
        &ycoding_store::session::Document::new(JsonValue::String(identity.clone()))?,
        now,
    )
}

pub(crate) fn lifecycle_cues(
    snapshot: &ycoding_store::Snapshot,
    session: &ycoding_schema::session::Id,
) -> Result<Vec<LifecycleCue>, ycoding_store::Error> {
    let mut cues = Vec::new();
    for event in ["session.compacted", "session.recovered", "memory.changed"] {
        let key = cue_key(session, event);
        if let Some(value) = ycoding_store::resources::get_kv(snapshot, &key)?
            && let Some(identity) = cue_identity(value.value()).cloned()
        {
            use ycoding_schema::DomainDecode;
            let explicit = match value.value() {
                JsonValue::Object(data) => {
                    let Some(ids) = data
                        .get(&"explicit".into())
                        .and_then(|value| Vec::<skill::Id>::decode(value).ok())
                    else {
                        continue;
                    };
                    if !matches!(data.get(&"inputID".into()), Some(JsonValue::String(id)) if !id.is_empty())
                    {
                        continue;
                    }
                    ids
                }
                JsonValue::String(_) => Vec::new(),
                _ => continue,
            };
            cues.push(LifecycleCue {
                key,
                event,
                identity,
                explicit,
            });
        }
    }
    Ok(cues)
}

fn cue_identity(value: &JsonValue) -> Option<&LosslessString> {
    match value {
        JsonValue::String(identity) => Some(identity),
        JsonValue::Object(data) => match data.get(&"identity".into()) {
            Some(JsonValue::String(identity)) => Some(identity),
            _ => None,
        },
        _ => None,
    }
}

pub(crate) fn assign_cues(
    tx: &mut ycoding_store::Write<'_>,
    cues: &[LifecycleCue],
    input: &LosslessString,
    explicit: &[skill::Id],
    now: i64,
) -> Result<(), ycoding_store::Error> {
    for cue in cues {
        if tx
            .get::<ycoding_store::resources::KvTable>(&super::key(&cue.key))?
            .is_some_and(|row| cue_identity(row.value.value()) == Some(&cue.identity))
        {
            let value = ycoding_schema::ObjectEncoder::new()
                .field("identity", &cue.identity)
                .field("inputID", input)
                .field("explicit", &explicit.to_vec())
                .finish();
            ycoding_store::resources::set_kv(
                tx,
                &cue.key,
                &ycoding_store::session::Document::new(value)?,
                now,
            )?;
        }
    }
    Ok(())
}

pub(crate) fn acknowledge_cues(
    tx: &mut ycoding_store::Write<'_>,
    cues: &[LifecycleCue],
) -> Result<(), ycoding_store::Error> {
    for cue in cues {
        if tx
            .get::<ycoding_store::resources::KvTable>(&super::key(&cue.key))?
            .is_some_and(|row| cue_identity(row.value.value()) == Some(&cue.identity))
        {
            ycoding_store::resources::remove_kv(tx, &cue.key)?;
        }
    }
    Ok(())
}

pub(crate) fn mark_origin(
    tx: &mut ycoding_store::Write<'_>,
    event: &ycoding_store::session::NewEvent,
    automatic: bool,
) -> Result<(), ycoding_store::Error> {
    let session = ycoding_schema::session::Id::new(event.aggregate_id.clone())
        .map_err(|_| ycoding_store::Error::Rejected("Invalid Session ID"))?;
    let id = ycoding_schema::event::Id::new(event.id.clone())
        .map_err(|_| ycoding_store::Error::Rejected("Invalid event ID"))?;
    let message = ycoding_schema::session_message::Id::from_event(&id);
    ycoding_store::resources::set_kv(
        tx,
        &automatic_key(&session, &message),
        &ycoding_store::session::Document::new(JsonValue::Bool(automatic))?,
        event.created,
    )
}

pub(crate) async fn activate_with_origin(
    store: &super::store::Service,
    session_id: &ycoding_schema::session::Id,
    fields: JsonValue,
    now: i64,
    automatic: bool,
) -> Result<ycoding_schema::session_message::Id, ycoding_store::Error> {
    let JsonValue::Object(mut data) = fields else {
        return Err(ycoding_store::Error::Rejected(
            "Skill event fields must be an object",
        ));
    };
    data.insert(
        "sessionID".into(),
        ycoding_schema::DomainEncode::encode(session_id),
    );
    let event_id = super::projector::random_event_id()?;
    let message = ycoding_schema::session_message::Id::from_event(&event_id);
    let event = ycoding_store::session::NewEvent {
        id: event_id.as_lossless().clone(),
        aggregate_id: session_id.as_lossless().clone(),
        created: now,
        type_: "session.skill.activated.1".into(),
        data: JsonValue::Object(data),
    };
    store
        .client
        .submit(move |tx| {
            mark_origin(tx, &event, automatic)?;
            super::projector::append(tx, &event)
        })?
        .await?;
    Ok(message)
}

pub fn selected(metadata: Option<&JsonObject>) -> Vec<skill::Id> {
    selected_for_text(metadata, None)
}

pub(super) fn selected_for_text(
    metadata: Option<&JsonObject>,
    text: Option<&LosslessString>,
) -> Vec<skill::Id> {
    let Some(JsonValue::Array(skills)) =
        metadata.and_then(|metadata| metadata.get(&"skills".into()))
    else {
        return Vec::new();
    };
    let units = std::cell::OnceCell::new();
    skills
        .iter()
        .filter_map(|value| {
            let JsonValue::Object(fields) = value else {
                return None;
            };
            let Some(JsonValue::String(id)) = fields.get(&"id".into()) else {
                return None;
            };
            if let Some(text) = text
                && fields.get(&"textMention".into()) == Some(&JsonValue::Bool(true))
                && !mentioned(
                    units.get_or_init(|| text.code_units().collect::<Vec<_>>()),
                    id,
                )
            {
                return None;
            }
            (!id.as_str().is_some_and(|id| id.trim().is_empty())).then(|| id.clone())
        })
        .collect()
}

pub fn mentions(text: &LosslessString, available: &[skill::Id]) -> Vec<skill::Id> {
    let text = text.code_units().collect::<Vec<_>>();
    available
        .iter()
        .filter(|id| mentioned(&text, id))
        .cloned()
        .collect()
}

fn mentioned(text: &[u16], id: &skill::Id) -> bool {
    let mut token = vec![36];
    token.extend(id.code_units());
    if token.len() == 1 || token.len() > text.len() {
        return false;
    }
    text.windows(token.len())
        .enumerate()
        .any(|(start, window)| {
            if window != token {
                return false;
            }
            let begins = start == 0 || is_whitespace(text[start - 1]);
            let end = start + token.len();
            let ends = end == text.len() || is_delimiter(text[end]);
            begins && ends
        })
}

fn is_whitespace(unit: u16) -> bool {
    char::from_u32(u32::from(unit)).is_some_and(crate::resources::discovery::whitespace)
}

fn is_delimiter(unit: u16) -> bool {
    is_whitespace(unit)
        || matches!(
            unit,
            33 | 34 | 39 | 40 | 41 | 44 | 46 | 58 | 59 | 63 | 96 | 93
        )
}

#[cfg(test)]
mod tests {
    use super::{mentions, path_triggered, selected};
    use ycoding_schema::{DomainDecode, JsonObject, JsonValue, parse_json, skill};

    fn ids(values: &[&str]) -> Vec<skill::Id> {
        values.iter().map(|value| (*value).into()).collect()
    }

    #[test]
    fn path_cues_treat_leading_negation_and_comment_characters_as_literals() {
        let metadata = |pattern: &str| {
            JsonObject::decode(
                &parse_json(&format!(r#"{{"activation":"auto","paths":"{pattern}"}}"#)).unwrap(),
            )
            .unwrap()
        };
        let negation = metadata("!secret/**");
        assert!(path_triggered(&negation, "!secret/file.rs"));
        assert!(!path_triggered(&negation, "unrelated/file.rs"));
        assert!(!path_triggered(&negation, "secret/file.rs"));
        let comment = metadata("#notes/*.md");
        assert!(path_triggered(&comment, "#notes/readme.md"));
        assert!(!path_triggered(&comment, "notes/readme.md"));
        let ordinary = metadata("rust/**/lib?.rs");
        assert!(path_triggered(&ordinary, "rust/lib1.rs"));
        assert!(path_triggered(&ordinary, "rust/crates/core/lib2.rs"));
        assert!(!path_triggered(&ordinary, "rust/crates/core/lib22.rs"));
    }

    #[test]
    fn mention_matching_obeys_known_exact_token_boundaries_and_catalog_order() {
        let available = ids(&["audit", "audit-long", "audit.v2"]);
        for text in [
            "$audit",
            "Use $audit, then report",
            "\n$audit!",
            "$audit)",
            "$audit'",
            "$audit\"",
            "$audit`",
        ] {
            assert_eq!(
                mentions(&text.into(), &available),
                ids(&["audit"]),
                "{text}"
            );
        }
        for text in [
            "costs $10",
            "$VAR",
            "$unknown",
            "path/$audit",
            "`$audit`",
            "'$audit'",
            "\\$audit",
            "$$audit",
            "$audit_extra",
            "$audit-longer",
            "$audit}",
        ] {
            assert!(mentions(&text.into(), &available).is_empty(), "{text}");
        }
        assert_eq!(
            mentions(&"$audit-long, $audit.v2 $audit $audit".into(), &available),
            available
        );
    }

    #[test]
    fn selected_reads_only_nonblank_string_ids_from_skill_metadata() {
        let mut metadata = JsonObject::new();
        metadata.insert(
            "skills".into(),
            JsonValue::Array(vec![
                JsonValue::Object(object("audit")),
                JsonValue::Object(object("  ")),
                JsonValue::Object(object("")),
                JsonValue::String("audit".into()),
                JsonValue::Object(object_number()),
            ]),
        );
        assert_eq!(selected(Some(&metadata)), ids(&["audit"]));
        assert!(selected(None).is_empty());
        assert!(selected(Some(&JsonObject::new())).is_empty());
    }

    #[test]
    fn edited_text_releases_only_auto_detected_mentions_not_explicit_selections() {
        let mut detected = object("demo");
        detected.insert("textMention".into(), JsonValue::Bool(true));
        let mut metadata = JsonObject::new();
        metadata.insert(
            "skills".into(),
            JsonValue::Array(vec![
                JsonValue::Object(object("chosen")),
                JsonValue::Object(detected),
            ]),
        );
        assert_eq!(
            super::selected_for_text(Some(&metadata), Some(&"updated".into())),
            ids(&["chosen"])
        );
        assert_eq!(
            super::selected_for_text(Some(&metadata), Some(&"keep $demo".into())),
            ids(&["chosen", "demo"])
        );
    }

    fn object(id: &str) -> JsonObject {
        let mut object = JsonObject::new();
        object.insert("id".into(), JsonValue::String(id.into()));
        object
    }

    fn object_number() -> JsonObject {
        let mut object = JsonObject::new();
        object.insert("id".into(), JsonValue::Number(1.0));
        object
    }
}
