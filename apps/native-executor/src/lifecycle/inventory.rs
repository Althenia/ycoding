use super::{THREAD_SOURCE, catalog, check_fields, flag, limit, native_string, optional, thread};
use crate::{Fault, Runtime};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use ycoding_client::Scope;

pub(super) async fn list<R: Runtime>(
    runtime: &R,
    directory: &str,
    params: &Value,
) -> Result<Value, Fault> {
    check_fields(
        params,
        &[
            "archived",
            "currentAccountOnly",
            "cursor",
            "cwd",
            "excludedThreadIds",
            "includedThreadIds",
            "limit",
            "modelProviders",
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
    if optional(params, "sortKey")?.is_some_and(|key| key != "updated_at") {
        return Err(Fault::unsupported(
            "Thread inventory supports updated_at sorting",
        ));
    }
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
    if sources.is_some_and(|values| {
        !values.is_empty() && !values.iter().any(|source| source == THREAD_SOURCE)
    }) {
        return Ok(json!({"data":[],"nextCursor":null,"backwardsCursor":null}));
    }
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
    let order = if ascending != backward { "asc" } else { "desc" };
    const PAGE: usize = 50;
    let base = json!({"directory":directory,"parentID":null,"background":"exclude","order":order,"limit":PAGE});
    let mut query = base.clone();
    let mut seen = BTreeSet::new();
    let mut found = anchor.is_none();
    let mut entries = Vec::new();
    let mut prior = false;
    let mut default = None;
    loop {
        let mut result = runtime
            .call("session.list", Scope::Machine, json!({"query":query}))
            .await?;
        let batch = result["data"]
            .as_array_mut()
            .map(std::mem::take)
            .ok_or_else(|| Fault::internal("Runtime returned invalid Session inventory"))?;
        let complete = batch.len() < PAGE;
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
            if info["model"].is_null() {
                if default.is_none() {
                    default = Some(catalog::default_selection(runtime, directory).await?);
                }
                info["model"] = default.clone().unwrap_or_default();
            }
            if providers.is_some_and(|values| {
                !values
                    .iter()
                    .any(|provider| provider == &info["model"]["providerID"])
            }) {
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
    let active = if entries.is_empty() {
        json!({})
    } else {
        runtime
            .call("session.active", Scope::Machine, json!({}))
            .await?
    };
    let data = entries
        .iter()
        .map(|entry| thread(entry, directory, &active, Vec::new()))
        .collect::<Result<Vec<_>, _>>()?;
    let next = if if backward {
        prior || anchor.is_some()
    } else {
        more
    } {
        data.last()
            .and_then(|item| item["id"].as_str())
            .map(|id| format!("next:{id}"))
    } else {
        None
    };
    let previous = if if backward {
        more
    } else {
        prior || anchor.is_some()
    } {
        data.first()
            .and_then(|item| item["id"].as_str())
            .map(|id| format!("previous:{id}"))
    } else {
        None
    };
    Ok(json!({"data":data,"nextCursor":next,"backwardsCursor":previous}))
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
