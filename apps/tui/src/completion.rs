use serde_json::Value;
use ycoding_client::{Client, Location, Scope};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Mode {
    Mention,
    Resource,
    Skill,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Trigger {
    pub mode: Mode,
    pub start: usize,
    pub query: String,
}

pub(crate) fn trigger(text: &str, cursor: usize) -> Option<Trigger> {
    let before = text.get(..cursor)?;
    for (ch, mode) in [
        ('@', Mode::Mention),
        ('$', Mode::Skill),
        ('#', Mode::Resource),
    ] {
        let Some(start) = before.rfind(ch) else {
            continue;
        };
        if before[start..].chars().any(char::is_whitespace) {
            continue;
        }
        if let Some(previous) = before[..start].chars().next_back()
            && !previous.is_whitespace()
            && !"([{<\"'`,;:=|".contains(previous)
        {
            continue;
        }
        return Some(Trigger {
            mode,
            start,
            query: before[start + 1..].to_owned(),
        });
    }
    None
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Kind {
    File {
        uri: String,
        name: String,
        description: Option<String>,
        directory: bool,
    },
    Agent {
        id: String,
    },
    Skill {
        id: String,
        name: String,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Entry {
    pub display: String,
    pub description: String,
    pub kind: Kind,
}

#[derive(Clone, Debug)]
pub(crate) struct State {
    pub trigger: Trigger,
    pub selected: usize,
    pub files: Vec<Entry>,
    pub references: Vec<Entry>,
    pub pending: bool,
    pub failed: bool,
    pub settled: bool,
    pub serial: u64,
}

impl State {
    pub fn entries(&self, agents: &[Value], skills: &[Value]) -> Vec<Entry> {
        let mut catalog = self.references.clone();
        catalog.extend(catalog_for(self.trigger.mode, agents, skills));
        if self.trigger.mode == Mode::Mention {
            let alias = self
                .trigger
                .query
                .split(['/', '#'])
                .next()
                .unwrap_or_default();
            if let Some(reference) = self
                .references
                .iter()
                .find(|entry| entry.display == format!("@{alias}") && !alias.is_empty())
            {
                return vec![reference.clone()];
            }
        }
        let matches = search(&catalog, &self.trigger.query, self.trigger.mode);
        matches
            .into_iter()
            .map(|index| catalog[index].clone())
            .chain(self.files.clone())
            .collect()
    }
}

pub(crate) fn catalog_for(mode: Mode, agents: &[Value], skills: &[Value]) -> Vec<Entry> {
    let mut entries = Vec::new();
    if mode != Mode::Mention {
        for skill in skills {
            let (Some(id), Some(name)) = (skill["id"].as_str(), skill["name"].as_str()) else {
                continue;
            };
            entries.push(Entry {
                display: if mode == Mode::Resource {
                    name.to_owned()
                } else {
                    format!("${id}")
                },
                description: skill["description"].as_str().unwrap_or(name).to_owned(),
                kind: Kind::Skill {
                    id: id.to_owned(),
                    name: name.to_owned(),
                },
            });
        }
    }
    if mode != Mode::Skill {
        for agent in agents {
            if agent["hidden"] == true || agent["mode"] == "primary" || agent["id"] == "btw" {
                continue;
            }
            let (Some(id), Some(name)) = (agent["id"].as_str(), agent["name"].as_str()) else {
                continue;
            };
            entries.push(Entry {
                display: if mode == Mode::Resource {
                    name.to_owned()
                } else {
                    format!("@{id}")
                },
                description: String::new(),
                kind: Kind::Agent { id: id.to_owned() },
            });
        }
    }
    entries
}

pub(crate) fn search(entries: &[Entry], query: &str, mode: Mode) -> Vec<usize> {
    if query.is_empty() {
        return (0..entries.len()).collect();
    }
    let fields = entries
        .iter()
        .map(|entry| {
            if mode == Mode::Skill {
                vec![entry.display.as_str(), entry.description.as_str()]
            } else {
                vec![entry.display.as_str()]
            }
        })
        .collect::<Vec<_>>();
    let prefix = format!(
        "{}{query}",
        match mode {
            Mode::Mention => '@',
            Mode::Resource => '#',
            Mode::Skill => '$',
        }
    );
    crate::fuzzy::command_rank(query, &fields, |index, _, score| {
        if mode == Mode::Mention && score < 0.5 {
            return 0.0;
        }
        if entries[index].display.starts_with(&prefix) {
            score * 2.0
        } else {
            score
        }
    })
}

pub(crate) fn expand_directory(path: &str) -> String {
    format!(
        "@{}/",
        path.trim()
            .trim_start_matches('@')
            .trim_end_matches(['/', '\\'])
    )
}

pub(crate) fn skill_ranges(text: &str, skills: &[Value]) -> Vec<std::ops::Range<usize>> {
    let mut ranges = Vec::new();
    for skill in skills {
        let (Some(id), Some(name)) = (skill["id"].as_str(), skill["name"].as_str()) else {
            continue;
        };
        if id.trim().is_empty() || name.trim().is_empty() {
            continue;
        }
        let token = format!("${id}");
        for (start, _) in text.match_indices(&token) {
            let end = start + token.len();
            if (start == 0
                || text[..start]
                    .chars()
                    .next_back()
                    .is_some_and(char::is_whitespace))
                && text[end..]
                    .chars()
                    .next()
                    .is_none_or(|ch| ch.is_whitespace() || ".,!?;:)]}'\"`".contains(ch))
            {
                ranges.push(start..end);
            }
        }
    }
    ranges.sort_by_key(|range| (range.start, range.end));
    ranges.dedup();
    ranges
}

pub(crate) fn skill_metadata(text: &str, skills: &[Value], selected: Vec<Value>) -> Vec<Value> {
    let mut mentioned = Vec::new();
    for skill in skills {
        let (Some(id), Some(name)) = (skill["id"].as_str(), skill["name"].as_str()) else {
            continue;
        };
        if id.trim().is_empty() || name.trim().is_empty() {
            continue;
        }
        let token = format!("${id}");
        let found = text.match_indices(&token).find(|(at, _)| {
            let at = *at;
            (at == 0
                || text[..at]
                    .chars()
                    .next_back()
                    .is_some_and(char::is_whitespace))
                && text[at + token.len()..]
                    .chars()
                    .next()
                    .is_none_or(|ch| ch.is_whitespace() || ".,!?;:)]}'\"`".contains(ch))
        });
        if let Some((at, _)) = found {
            mentioned.push((at, serde_json::json!({"id":id,"name":name})));
        }
    }
    mentioned.sort_by_key(|(at, _)| *at);
    let mut result = mentioned
        .into_iter()
        .map(|(_, value)| value)
        .collect::<Vec<_>>();
    for skill in selected {
        if !result.iter().any(|existing| existing["id"] == skill["id"]) {
            result.push(skill);
        }
    }
    result
}

pub(crate) async fn files(
    client: &Client,
    location: &Location,
    query: &str,
) -> (Result<Vec<Entry>, String>, Vec<Entry>) {
    let base = query.rsplit_once('#').map_or(query, |(base, _)| base);
    let find = |kind: &'static str, limit| {
        crate::wire::read(
            client,
            "fs.find",
            Scope::Location(location.clone()),
            serde_json::json!({"query":{"query":base,"type":kind,"limit":limit}}),
        )
    };
    let references = crate::wire::read(
        client,
        "reference.list",
        Scope::Location(location.clone()),
        serde_json::json!({"query":{}}),
    );
    let resources = crate::wire::read(
        client,
        "mcp.resource.catalog",
        Scope::Location(location.clone()),
        serde_json::json!({"query":{}}),
    );
    let (directories, files, references, resources) = futures_util::join!(
        find("directory", 8),
        find("file", 20),
        references,
        resources
    );
    let mut extra = Vec::new();
    if let Ok(value) = references {
        let items = value["data"].as_array();
        for item in items
            .into_iter()
            .flatten()
            .filter(|item| item["hidden"] != true)
        {
            let (Some(name), Some(path)) = (item["name"].as_str(), item["path"].as_str()) else {
                continue;
            };
            let Ok(uri) = url::Url::from_file_path(path) else {
                continue;
            };
            extra.push(Entry {
                display: format!("@{name}"),
                description: item["description"].as_str().unwrap_or_default().to_owned(),
                kind: Kind::File {
                    uri: uri.to_string(),
                    name: name.to_owned(),
                    description: None,
                    directory: false,
                },
            });
        }
    }
    if let Ok(value) = resources {
        let items = value["data"]["resources"].as_array();
        for item in items.into_iter().flatten() {
            let (Some(name), Some(uri)) = (item["name"].as_str(), item["uri"].as_str()) else {
                continue;
            };
            let description = item["description"].as_str().map(str::to_owned);
            extra.push(Entry {
                display: name.to_owned(),
                description: description.clone().unwrap_or_default(),
                kind: Kind::File {
                    uri: uri.to_owned(),
                    name: name.to_owned(),
                    description,
                    directory: false,
                },
            });
        }
    }
    if directories.is_err() && files.is_err() {
        return (Err("Could not search files".into()), extra);
    }
    let mut seen = std::collections::HashSet::new();
    let mut result = Vec::new();
    for (items, directory) in [(directories, true), (files, false)] {
        let Ok(value) = items else { continue };
        let list = value["data"].as_array();
        for item in list.into_iter().flatten() {
            let Some(path) = item["path"].as_str() else {
                continue;
            };
            let key = path.replace('\\', "/").trim_end_matches('/').to_owned();
            if !seen.insert(key) {
                continue;
            }
            let Ok(mut uri) =
                url::Url::from_file_path(std::path::Path::new(&location.directory).join(path))
            else {
                continue;
            };
            let mut name = path.to_owned();
            if !directory && let Some((_, range)) = query.rsplit_once('#') {
                let (start, end) = range.split_once('-').unwrap_or((range, ""));
                if let Ok(start) = start.parse::<u64>() {
                    uri.query_pairs_mut()
                        .append_pair("start", &start.to_string());
                    name.push_str(&format!("#{start}"));
                    if let Ok(end) = end.parse::<u64>()
                        && end > start
                    {
                        uri.query_pairs_mut().append_pair("end", &end.to_string());
                        name.push_str(&format!("-{end}"));
                    }
                }
            }
            result.push(Entry {
                display: name.clone(),
                description: String::new(),
                kind: Kind::File {
                    uri: uri.to_string(),
                    name,
                    description: None,
                    directory,
                },
            });
        }
    }
    if !base.trim().is_empty() {
        let keys = result
            .iter()
            .map(|entry| {
                entry
                    .display
                    .replace('\\', "/")
                    .trim_end_matches('/')
                    .to_owned()
            })
            .collect::<Vec<_>>();
        let fields = keys
            .iter()
            .map(|key| vec![key.as_str()])
            .collect::<Vec<_>>();
        let scores = std::cell::RefCell::new(vec![0.0; fields.len()]);
        crate::fuzzy::command_rank(&base.replace('\\', "/"), &fields, |index, _, score| {
            scores.borrow_mut()[index] = score;
            score
        });
        let scores = scores.into_inner();
        let best = scores.iter().copied().fold(0.0_f64, f64::max);
        if best > 0.0 {
            let mut ordered = Vec::with_capacity(result.len());
            ordered.extend(
                result
                    .iter()
                    .enumerate()
                    .filter(|(index, _)| scores[*index] == best)
                    .map(|(_, entry)| entry.clone()),
            );
            ordered.extend(
                result
                    .into_iter()
                    .enumerate()
                    .filter(|(index, _)| scores[*index] != best)
                    .map(|(_, entry)| entry),
            );
            return (Ok(ordered), extra);
        }
    }
    (Ok(result), extra)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{launch::Selection, session::App, terminal::Key};
    use serde_json::json;
    use ycoding_client::Location;

    #[test]
    fn skill_completion_inserts_a_selected_skill_in_the_composer() {
        let mut app = App::new(
            Location {
                directory: "/repo".into(),
                workspace_id: None,
            },
            Selection::Exact("ses_completion".into()),
        );
        app.skill_catalog = vec![json!({"id":"review", "name":"Review"})];
        for key in [Key::Char('$'), Key::Char('r'), Key::Enter] {
            if key == Key::Enter {
                let frame = crate::view::frame(&app, (80, 24));
                assert!(frame.lines.iter().any(|line| line.text.contains("$review")));
            }
            app.press(key, (80, 24));
        }
        assert_eq!(app.draft.text(), "$review ");
    }

    #[test]
    fn metadata_includes_selected_and_typed_skills_without_prefix_collisions() {
        let skills = vec![
            json!({"id":"review", "name":"Review"}),
            json!({"id":"reviewer", "name":"Reviewer"}),
        ];
        assert_eq!(
            skill_metadata(
                "run $reviewer, then $review",
                &skills,
                vec![json!({"id":"review", "name":"Review"})]
            ),
            vec![
                json!({"id":"reviewer", "name":"Reviewer"}),
                json!({"id":"review", "name":"Review"})
            ]
        );
        assert!(skill_metadata("x$review $reviewerSuffix", &skills, vec![]).is_empty());
    }

    #[test]
    fn triggers_respect_token_boundaries_and_utf8_offsets() {
        assert_eq!(
            trigger("雪 (@src", "雪 (@src".len()).unwrap(),
            Trigger {
                mode: Mode::Mention,
                start: 5,
                query: "src".into()
            }
        );
        assert!(trigger("a@b", 3).is_none());
        assert!(trigger("src/@", 5).is_none());
        assert!(trigger("$foo bar", 8).is_none());
        assert_eq!(trigger("(#rev", 5).unwrap().mode, Mode::Resource);
        assert_eq!(expand_directory("@src\\ "), "@src/");
    }

    #[test]
    fn catalogs_filter_agents_and_keep_skills_first() {
        let agents = vec![
            json!({"id":"build","name":"Build","mode":"primary"}),
            json!({"id":"a","name":"Agent","mode":"subagent"}),
            json!({"id":"btw","name":"Btw"}),
            json!({"id":"hidden","name":"Hidden","hidden":true}),
        ];
        let skills = vec![json!({"id":"s","name":"Skill"})];
        assert_eq!(
            catalog_for(Mode::Resource, &agents, &skills)
                .iter()
                .map(|entry| entry.display.as_str())
                .collect::<Vec<_>>(),
            ["Skill", "Agent"]
        );
        assert_eq!(
            catalog_for(Mode::Mention, &agents, &skills)[0].display,
            "@a"
        );
        assert_eq!(catalog_for(Mode::Skill, &agents, &skills)[0].display, "$s");
    }

    #[test]
    fn native_file_results_decode_to_domain_lists() {
        use prost::Message;
        use ycoding_protocol::{domain_json, encode_lossless, v5};
        let value = v5::FsFindResult {
            location: None,
            data: v5::FsFindResultData {
                items: vec![v5::FileSystemEntry {
                    path: encode_lossless(&"src/a.rs".encode_utf16().collect::<Vec<_>>()),
                    uri: None,
                    r#type: 1,
                }],
            },
        };
        let decoded =
            domain_json::decode("ycoding.v5.fs_find_Result", &value.encode_to_vec()).unwrap();
        let result = crate::wire::decode(decoded).unwrap();
        assert_eq!(result["data"][0]["path"], "src/a.rs");
        let request =
            crate::wire::encode(json!({"query":{"query":"src","type":"directory","limit":8}}));
        let bytes = domain_json::encode("ycoding.v5.fs_find_Request", &request, 8192).unwrap();
        let parsed = v5::FsFindRequest::decode(bytes.as_slice()).unwrap();
        assert_eq!(
            parsed.query.r#type,
            Some(v5::FsFindRequestQueryType::Directory as i32)
        );
        assert_eq!(parsed.query.limit, Some(8));
        for name in [
            "ycoding.v5.reference_list_Result_data",
            "ycoding.v5.Mcp_ResourceCatalog_resources",
        ] {
            let schema = domain_json::message(name).unwrap();
            assert_eq!(schema.fields.len(), 1);
            assert!(schema.fields[0].repeated);
        }
    }
}
