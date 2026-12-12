use super::{
    THREAD_SOURCE, catalog, check_fields, check_workspace, flag, limit,
    lineage::{Ancestry, TaskPages, ancestry},
    native_string, optional, session_read, thread,
};
use crate::{Fault, Runtime};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use ycoding_client::Scope;

const PAGE: usize = 50;

pub(super) async fn list<R: Runtime>(
    runtime: &R,
    directory: &str,
    params: &Value,
) -> Result<Value, Fault> {
    check_fields(
        params,
        &[
            "ancestorThreadId",
            "archived",
            "currentAccountOnly",
            "cursor",
            "cwd",
            "excludedThreadIds",
            "includedThreadIds",
            "limit",
            "modelProviders",
            "parentThreadId",
            "searchTerm",
            "sortDirection",
            "sortKey",
            "sourceKinds",
            "useStateDbOnly",
        ],
    )?;
    if flag(params, "currentAccountOnly")? {
        return Err(Fault::unsupported(
            "YCoding Sessions are not filtered by a ChatGPT account",
        ));
    }
    flag(params, "useStateDbOnly")?;
    let parent = optional(params, "parentThreadId")?;
    let ancestor = optional(params, "ancestorThreadId")?;
    if parent.is_some() && ancestor.is_some() {
        return Err(Fault::invalid(
            "parentThreadId and ancestorThreadId are mutually exclusive",
        ));
    }
    let relation = parent.or(ancestor);
    let archived = flag(params, "archived")?;
    let size = limit(params)?;
    let after = optional(params, "cursor")?;
    let (backward, anchor) = match after {
        None => (false, None),
        Some(cursor) => match cursor.split_once(':') {
            Some(("next", id)) if !id.is_empty() => (false, Some(id)),
            Some(("previous", id)) if !id.is_empty() => (true, Some(id)),
            _ => return Err(Fault::invalid("Invalid thread cursor")),
        },
    };
    if let Some(cwd) = params.get("cwd").filter(|value| !value.is_null()) {
        let same = if let Some(cwd) = cwd.as_str() {
            cwd == directory
        } else {
            cwd.as_array().is_some_and(|values| {
                !values.is_empty() && values.iter().all(|value| value == directory)
            })
        };
        if !same {
            return Err(Fault::invalid("cwd must match the attached workspace"));
        }
    }
    let sort = match optional(params, "sortKey")? {
        Some("updated_at") => "updated",
        None | Some("created_at") if relation.is_some() => "created",
        None => "updated",
        Some(_) => return Err(Fault::unsupported("Unsupported thread inventory sort key")),
    };
    let ascending = match optional(params, "sortDirection")? {
        None | Some("desc") => false,
        Some("asc") => true,
        Some(_) => return Err(Fault::invalid("sortDirection must be asc or desc")),
    };
    let providers = strings(params, "modelProviders")?;
    let included = strings(params, "includedThreadIds")?;
    let excluded = strings(params, "excludedThreadIds")?;
    let sources = strings(params, "sourceKinds")?;
    let search = params
        .get("searchTerm")
        .filter(|value| !value.is_null())
        .map(|value| {
            value
                .as_str()
                .map(str::to_lowercase)
                .ok_or_else(|| Fault::invalid("searchTerm must be a string"))
        })
        .transpose()?;
    let matches_thread = |info: &Value, id: &str| {
        archived != info["time"]["archived"].is_null()
            && included.is_none_or(|values| values.iter().any(|include| include == id))
            && excluded.is_none_or(|values| values.iter().all(|exclude| exclude != id))
            && search.as_ref().is_none_or(|needle| {
                info["title"]
                    .as_str()
                    .is_some_and(|title| title.to_lowercase().contains(needle))
            })
    };
    let matches_provider = |info: &Value| {
        providers.is_none_or(|values| {
            values.is_empty()
                || values
                    .iter()
                    .any(|provider| provider == &info["model"]["providerID"])
        })
    };
    let mut default = None;
    if let Some(id) = relation {
        let root = session_read(runtime, "session.get", id).await?;
        if root["id"] != id {
            return Err(Fault::internal("Runtime returned the wrong Session"));
        }
        let ancestry = ancestry(runtime, directory, &root).await?;
        if sources.is_some_and(|values| {
            !values.is_empty()
                && !values
                    .iter()
                    .any(|source| source == "subAgentThreadSpawn" || source == "subAgent")
        }) {
            return Ok(page(Vec::new(), false, false));
        }
        let mut entries = Vec::new();
        for mut entry in descendants(runtime, directory, id, ancestry, ancestor.is_some()).await? {
            let id = native_string(&entry.info, "id")?;
            if !matches_thread(&entry.info, id) {
                continue;
            }
            resolve_model(runtime, directory, &mut entry.info, &mut default).await?;
            if matches_provider(&entry.info) {
                let time = entry.info["time"][sort]
                    .as_f64()
                    .ok_or_else(|| Fault::internal("Runtime returned an invalid timestamp"))?;
                entries.push((time, entry));
            }
        }
        entries.sort_by(|(left_time, left), (right_time, right)| {
            let order = left_time.total_cmp(right_time).then_with(|| {
                left.ancestry
                    .children
                    .last()
                    .cmp(&right.ancestry.children.last())
            });
            if ascending { order } else { order.reverse() }
        });
        let position = anchor
            .map(|id| {
                entries
                    .iter()
                    .position(|(_, entry)| entry.info["id"] == id)
                    .ok_or_else(|| Fault::invalid("Thread cursor is no longer valid"))
            })
            .transpose()?;
        let start = match position {
            Some(index) if backward => index.saturating_sub(size),
            Some(index) => index + 1,
            None => 0,
        };
        let end = if backward {
            position.unwrap_or(0)
        } else {
            (start + size).min(entries.len())
        };
        let selected = &entries[start..end];
        let active = activity(runtime, selected.is_empty()).await?;
        let data = selected
            .iter()
            .map(|(_, entry)| {
                let mut output = thread(&entry.info, directory, &active, Vec::new())?;
                entry
                    .ancestry
                    .project_managed(&entry.info, &entry.role, &mut output)?;
                Ok(output)
            })
            .collect::<Result<Vec<_>, Fault>>()?;
        return Ok(page(data, end < entries.len(), start > 0));
    }
    if sources.is_some_and(|values| {
        !values.is_empty() && !values.iter().any(|source| source == THREAD_SOURCE)
    }) {
        return Ok(page(Vec::new(), false, false));
    }
    let order = if ascending != backward { "asc" } else { "desc" };
    let base = json!({"directory":directory,"parentID":null,"background":"exclude","order":order,"limit":PAGE});
    let mut query = base.clone();
    let mut seen = BTreeSet::new();
    let mut found = anchor.is_none();
    let mut entries = Vec::new();
    let mut prior = false;
    loop {
        let mut result = runtime
            .call("session.list", Scope::Machine, json!({"query":query}))
            .await?;
        let batch = result["data"]
            .as_array_mut()
            .map(std::mem::take)
            .ok_or_else(|| Fault::internal("Runtime returned invalid Session inventory"))?;
        let complete = batch.len() < PAGE || result["cursor"]["next"].is_null();
        for mut info in batch {
            let id = native_string(&info, "id")?;
            if info["location"]["directory"] != directory
                || !info["location"]["workspaceID"].is_null()
                || !info["parentID"].is_null()
                || info["scope"] != "bound"
            {
                continue;
            }
            if !found && Some(id) == anchor {
                found = true;
                continue;
            }
            if !matches_thread(&info, id) {
                continue;
            }
            resolve_model(runtime, directory, &mut info, &mut default).await?;
            if !matches_provider(&info) {
                continue;
            }
            if !found {
                prior = true;
                continue;
            }
            entries.push(info);
            if entries.len() > size {
                break;
            }
        }
        if complete || entries.len() > size {
            break;
        }
        let cursor = native_string(&result["cursor"], "next")?;
        if !seen.insert(cursor.to_owned()) {
            return Err(Fault::internal(
                "Runtime repeated a thread inventory cursor",
            ));
        }
        query = base.clone();
        query["cursor"] = json!(cursor);
    }
    if !found {
        return Err(Fault::invalid("Thread cursor is no longer valid"));
    }
    let more = entries.len() > size;
    entries.truncate(size);
    if backward {
        entries.reverse();
    }
    let active = activity(runtime, entries.is_empty()).await?;
    let data = entries
        .iter()
        .map(|entry| thread(entry, directory, &active, Vec::new()))
        .collect::<Result<Vec<_>, _>>()?;
    let preceding = prior || anchor.is_some();
    let (next, previous) = if backward {
        (preceding, more)
    } else {
        (more, preceding)
    };
    Ok(page(data, next, previous))
}

fn page(data: Vec<Value>, next: bool, previous: bool) -> Value {
    let next = data
        .last()
        .filter(|_| next)
        .and_then(|item| item["id"].as_str())
        .map(|id| format!("next:{id}"));
    let previous = data
        .first()
        .filter(|_| previous)
        .and_then(|item| item["id"].as_str())
        .map(|id| format!("previous:{id}"));
    json!({"data":data,"nextCursor":next,"backwardsCursor":previous})
}

async fn activity<R: Runtime>(runtime: &R, empty: bool) -> Result<Value, Fault> {
    if empty {
        return Ok(json!({}));
    }
    runtime
        .call("session.active", Scope::Machine, json!({}))
        .await
}

async fn resolve_model<R: Runtime>(
    runtime: &R,
    directory: &str,
    info: &mut Value,
    default: &mut Option<Value>,
) -> Result<(), Fault> {
    if info["model"].is_null() {
        if default.is_none() {
            *default = Some(catalog::default_selection(runtime, directory).await?);
        }
        info["model"] = default.clone().unwrap_or_default();
    }
    Ok(())
}

struct Descendant {
    info: Value,
    ancestry: Ancestry,
    role: String,
}

async fn descendants<R: Runtime>(
    runtime: &R,
    directory: &str,
    id: &str,
    ancestry: Ancestry,
    recursive: bool,
) -> Result<Vec<Descendant>, Fault> {
    let root = ancestry.root;
    let mut seen = BTreeSet::from([root.clone()]);
    seen.extend(ancestry.children.iter().cloned());
    let mut pending = VecDeque::from([(id.to_owned(), ancestry.children)]);
    let mut entries = Vec::new();
    while let Some((parent, path)) = pending.pop_front() {
        let sessions = child_sessions(runtime, directory, &parent).await?;
        if sessions.is_empty() {
            continue;
        }
        let mut pages = TaskPages::default();
        let mut roles = BTreeMap::new();
        while let Some(tasks) = pages.next(runtime, &parent).await? {
            for task in tasks {
                let id = native_string(&task, "sessionID")?;
                if sessions.contains_key(id) {
                    roles.insert(id.to_owned(), native_string(&task, "agent")?.to_owned());
                }
            }
            if roles.len() == sessions.len() {
                break;
            }
        }
        for (id, info) in sessions {
            let role = roles.remove(&id);
            if !recursive && role.is_none() {
                continue;
            }
            if !seen.insert(id.clone()) {
                return Err(Fault::internal("Session ancestry contains a cycle"));
            }
            let mut children = path.clone();
            children.push(id.clone());
            if recursive {
                pending.push_back((id, children.clone()));
            }
            if let Some(role) = role {
                entries.push(Descendant {
                    info,
                    ancestry: Ancestry {
                        root: root.clone(),
                        children,
                    },
                    role,
                });
            }
        }
    }
    Ok(entries)
}

async fn child_sessions<R: Runtime>(
    runtime: &R,
    directory: &str,
    parent: &str,
) -> Result<BTreeMap<String, Value>, Fault> {
    let base = json!({"directory":directory,"parentID":parent,"background":"exclude","order":"desc","limit":PAGE});
    let mut query = base.clone();
    let mut sessions = BTreeMap::new();
    let mut seen = BTreeSet::new();
    loop {
        let mut result = runtime
            .call("session.list", Scope::Machine, json!({"query":query}))
            .await?;
        let batch = result["data"]
            .as_array_mut()
            .map(std::mem::take)
            .ok_or_else(|| Fault::internal("Runtime returned invalid Session inventory"))?;
        let complete = batch.len() < PAGE || result["cursor"]["next"].is_null();
        for info in batch {
            if info["parentID"] == parent && check_workspace(&info, directory).is_ok() {
                sessions.insert(native_string(&info, "id")?.to_owned(), info);
            }
        }
        if complete {
            return Ok(sessions);
        }
        let cursor = native_string(&result["cursor"], "next")?;
        if !seen.insert(cursor.to_owned()) {
            return Err(Fault::internal(
                "Runtime repeated a thread inventory cursor",
            ));
        }
        query = base.clone();
        query["cursor"] = json!(cursor);
    }
}

fn strings<'a>(params: &'a Value, key: &str) -> Result<Option<&'a [Value]>, Fault> {
    params
        .get(key)
        .filter(|value| !value.is_null())
        .map(|value| {
            value
                .as_array()
                .filter(|items| items.iter().all(Value::is_string))
                .map(Vec::as_slice)
                .ok_or_else(|| Fault::invalid(&format!("{key} must be an array of strings")))
        })
        .transpose()
}
