use super::{check_fields, flag, limit, location, native_string, optional};
use crate::{Fault, Runtime};
use serde_json::{Value, json};

pub(super) async fn selection<R: Runtime>(
    runtime: &R,
    cwd: &str,
    params: &Value,
) -> Result<Value, Fault> {
    let model = optional(params, "model")?;
    let provider = optional(params, "modelProvider")?;
    let default = default_selection(runtime, cwd).await?;
    if !default.is_null()
        && model.is_none_or(|model| default["id"] == model)
        && provider.is_none_or(|provider| default["providerID"] == provider)
    {
        return Ok(default);
    }
    let Some(model) = model else {
        return Err(Fault::invalid(
            "No matching default model; select an available model",
        ));
    };
    let catalog = read(runtime, cwd, "model.list").await?;
    let mut candidates = catalog
        .as_array()
        .ok_or_else(invalid_catalog)?
        .iter()
        .filter(|entry| {
            entry["enabled"] == true
                && provider.is_none_or(|provider| entry["providerID"] == provider)
                && (entry["id"] == model
                    || identity(entry).is_ok_and(|qualified| qualified == model))
        });
    let chosen = candidates
        .next()
        .ok_or_else(|| Fault::invalid("Model is not available in this workspace"))?;
    if candidates.next().is_some() {
        return Err(Fault::invalid("Model is ambiguous; specify its provider"));
    }
    Ok(json!({"id":native_string(chosen,"id")?,"providerID":native_string(chosen,"providerID")?}))
}

pub(super) async fn default_selection<R: Runtime>(runtime: &R, cwd: &str) -> Result<Value, Fault> {
    Ok(read(runtime, cwd, "model.default").await?["selection"].take())
}

pub(super) async fn list<R: Runtime>(
    runtime: &R,
    cwd: &str,
    params: &Value,
) -> Result<Value, Fault> {
    check_fields(
        params,
        &["modelProvider", "cursor", "limit", "includeHidden"],
    )?;
    flag(params, "includeHidden")?;
    let size = limit(params)?;
    let provider = optional(params, "modelProvider")?;
    let after = optional(params, "cursor")?;
    let entries = read(runtime, cwd, "model.list").await?;
    let default = read(runtime, cwd, "model.default").await?;
    let default = &default["selection"];
    let mut models = Vec::new();
    for entry in entries.as_array().ok_or_else(invalid_catalog)? {
        if entry["enabled"] != true
            || provider.is_some_and(|provider| entry["providerID"] != provider)
        {
            continue;
        }
        let id = native_string(entry, "id")?;
        let is_default = default["providerID"] == entry["providerID"] && default["id"] == id;
        let variants = entry["variants"].as_array().ok_or_else(invalid_catalog)?;
        let effort = if is_default {
            default["variant"]
                .as_str()
                .and_then(|id| variants.iter().find(|variant| variant["id"] == id))
                .and_then(reasoning)
        } else {
            None
        }
        .or_else(|| reasoning(entry));
        let Some(effort) = effort else { continue };
        let efforts = variants
            .iter()
            .filter_map(reasoning)
            .chain(std::iter::once(effort))
            .collect::<std::collections::BTreeSet<_>>();
        let name = native_string(entry, "name")?;
        let modes = entry["capabilities"]["input"]
            .as_array()
            .ok_or_else(invalid_catalog)?
            .iter()
            .filter(|value| matches!(value.as_str(), Some("text" | "image" | "audio")))
            .collect::<Vec<_>>();
        models.push((identity(entry)?, json!({
            "model":id,"displayName":name,"description":name,"hidden":false,"isDefault":is_default,
            "defaultReasoningEffort":effort,"inputModalities":modes,
            "supportedReasoningEfforts":efforts.into_iter().map(|effort| json!({"reasoningEffort":effort,"description":effort})).collect::<Vec<_>>()
        })));
    }
    models.sort_by(|a, b| a.0.cmp(&b.0));
    let first = after
        .map(|after| models.partition_point(|(id, _)| id.as_str() <= after))
        .unwrap_or(0);
    let page = models
        .into_iter()
        .skip(first)
        .take(size + 1)
        .collect::<Vec<_>>();
    let next = (page.len() > size).then(|| &page[size - 1].0);
    let data = page
        .iter()
        .take(size)
        .map(|(id, model)| {
            let mut model = model.clone();
            model["id"] = json!(id);
            model
        })
        .collect::<Vec<_>>();
    Ok(json!({"data":data,"nextCursor":next}))
}

fn reasoning(entry: &Value) -> Option<&str> {
    entry["settings"]["reasoningEffort"]
        .as_str()
        .filter(|effort| !effort.is_empty())
}

fn identity(entry: &Value) -> Result<String, Fault> {
    Ok(format!(
        "{}/{}",
        native_string(entry, "providerID")?,
        native_string(entry, "id")?
    ))
}

async fn read<R: Runtime>(runtime: &R, cwd: &str, operation: &'static str) -> Result<Value, Fault> {
    runtime
        .call(operation, location(cwd), json!({"query":{}}))
        .await
}

fn invalid_catalog() -> Fault {
    Fault::internal("Runtime returned an invalid model catalog")
}
