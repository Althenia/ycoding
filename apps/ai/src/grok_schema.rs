use crate::{
    Error,
    json::{self, get, s},
};
use ycoding_schema::{JsonObject, JsonValue, LosslessString};

pub(crate) const MAX_DEPTH: usize = 64;
pub(crate) const MAX_NODES: usize = 16_384;
pub(crate) const MAX_BYTES: usize = 2 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SchemaViolation {
    pub tool_index: Option<usize>,
    pub tool_name: Option<String>,
    pub pointer: String,
    pub reason: &'static str,
}

impl SchemaViolation {
    fn format_safe(&self) -> String {
        match (self.tool_index, self.tool_name.as_deref()) {
            (Some(index), Some(name)) => {
                format!(
                    "tool[{index}] ({}) at {}: {}",
                    safe_identifier(name),
                    self.pointer,
                    self.reason
                )
            }
            (Some(index), None) => format!("tool[{index}] at {}: {}", self.pointer, self.reason),
            (None, _) => format!("text.format.schema at {}: {}", self.pointer, self.reason),
        }
    }
}

fn safe_identifier(name: &str) -> String {
    if !name.is_empty()
        && name.len() <= 64
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.' | b':'))
    {
        name.to_owned()
    } else {
        "<redacted>".to_owned()
    }
}

pub(crate) fn escape_pointer_token(token: &str) -> String {
    token.replace('~', "~0").replace('/', "~1")
}

fn push_pointer(base: &str, token: &str) -> String {
    format!("{base}/{}", escape_pointer_token(token))
}

/// Projects function-tool parameter schemas on the outgoing Grok copy only.
/// Leaves hosted/native tools, `text.format.schema`, and unrelated keywords untouched.
pub(crate) fn project_request_body(body: &mut JsonValue) -> Result<(), Error> {
    let JsonValue::Object(root) = body else {
        return Ok(());
    };
    let Some(JsonValue::Array(tools)) = root.get_mut(&"tools".into()) else {
        return Ok(());
    };
    for (index, tool) in tools.iter_mut().enumerate() {
        if get(tool, "type").and_then(json::text) != Some("function") {
            continue;
        }
        let tool_name = get(tool, "name")
            .and_then(json::text)
            .map(ToOwned::to_owned);
        let JsonValue::Object(fields) = tool else {
            continue;
        };
        let Some(parameters) = fields.get(&"parameters".into()) else {
            continue;
        };
        let projected = project_tool_parameters(parameters, index, tool_name.as_deref())?;
        fields.insert("parameters".into(), projected);
    }
    Ok(())
}

struct ProjectContext<'a> {
    tool_index: usize,
    tool_name: Option<&'a str>,
    nodes: usize,
}

impl<'a> ProjectContext<'a> {
    fn fail(&self, pointer: &str, reason: &'static str) -> Error {
        let violation = SchemaViolation {
            tool_index: Some(self.tool_index),
            tool_name: self.tool_name.map(ToOwned::to_owned),
            pointer: pointer.to_owned(),
            reason,
        };
        Error::invalid(format!(
            "Grok tool schema cannot be projected safely: {}",
            violation.format_safe()
        ))
    }
}

pub(crate) fn project_tool_parameters(
    schema: &JsonValue,
    tool_index: usize,
    tool_name: Option<&str>,
) -> Result<JsonValue, Error> {
    let mut ctx = ProjectContext {
        tool_index,
        tool_name,
        nodes: 0,
    };
    if ycoding_schema::stringify_json(schema).len() > MAX_BYTES {
        return Err(ctx.fail("", "schema_byte_limit_exceeded"));
    }
    let flattened = flatten_top_level_union(schema, &ctx)?;
    project_schema_node(&flattened, "", 0, &mut ctx)
}

fn merge_string_enum_variants(values: &[JsonValue]) -> Option<JsonValue> {
    let mut enum_values: Vec<JsonValue> = Vec::new();
    for variant in values {
        let JsonValue::Object(map) = variant else {
            return None;
        };
        let mut has_literal = false;
        for (key, val) in map.iter() {
            match key.as_str() {
                Some("type") => {
                    if json::text(val) != Some("string") {
                        return None;
                    }
                }
                Some("const") => {
                    if !matches!(val, JsonValue::String(_)) {
                        return None;
                    }
                    has_literal = true;
                    if !enum_values.contains(val) {
                        enum_values.push(val.clone());
                    }
                }
                Some("enum") => {
                    let JsonValue::Array(items) = val else {
                        return None;
                    };
                    if items.is_empty() || !items.iter().all(|v| matches!(v, JsonValue::String(_)))
                    {
                        return None;
                    }
                    has_literal = true;
                    for item in items {
                        if !enum_values.contains(item) {
                            enum_values.push(item.clone());
                        }
                    }
                }
                Some("description") => {}
                _ => return None,
            }
        }
        if !has_literal {
            return None;
        }
    }
    if enum_values.is_empty() {
        return None;
    }
    Some(json::object([
        ("type", s("string")),
        ("enum", JsonValue::Array(enum_values)),
    ]))
}

fn merge_property_variants(mut values: Vec<JsonValue>) -> JsonValue {
    if values.len() == 1 {
        values.remove(0)
    } else if let Some(merged) = merge_string_enum_variants(&values) {
        merged
    } else {
        json::object([("anyOf", JsonValue::Array(values))])
    }
}

fn flatten_top_level_union(
    schema: &JsonValue,
    ctx: &ProjectContext<'_>,
) -> Result<JsonValue, Error> {
    let JsonValue::Object(fields) = schema else {
        return Ok(schema.clone());
    };
    let has_one_of = fields.get(&"oneOf".into()).is_some();
    let has_any_of = fields.get(&"anyOf".into()).is_some();
    let has_discriminator = fields.get(&"discriminator".into()).is_some();
    if !has_one_of && !has_any_of && !has_discriminator {
        return Ok(schema.clone());
    }

    let mut groups: Vec<&[JsonValue]> = Vec::new();
    for (keyword, pointer, non_array_reason) in [
        ("oneOf", "/oneOf", "non_array_one_of"),
        ("anyOf", "/anyOf", "non_array_any_of"),
    ] {
        if let Some(value) = fields.get(&keyword.into()) {
            let JsonValue::Array(items) = value else {
                return Err(ctx.fail(pointer, non_array_reason));
            };
            if items.is_empty() {
                return Err(ctx.fail(pointer, "empty_combinator_or_tuple"));
            }
            for (index, item) in items.iter().enumerate() {
                let JsonValue::Object(branch) = item else {
                    return Err(ctx.fail(&format!("{pointer}/{index}"), "non_object_union_branch"));
                };
                if let Some(ty) = branch.get(&"type".into())
                    && json::text(ty) != Some("object")
                {
                    return Err(ctx.fail(
                        &format!("{pointer}/{index}/type"),
                        "non_object_union_branch",
                    ));
                }
            }
            groups.push(items.as_slice());
        }
    }

    let mut out = JsonObject::new();
    for (key, value) in fields.iter() {
        if matches!(key.as_str(), Some("oneOf" | "anyOf" | "discriminator")) {
            continue;
        }
        out.insert(key.clone(), value.clone());
    }
    out.insert("type".into(), s("object"));

    let mut properties: Vec<(LosslessString, Vec<JsonValue>)> = Vec::new();
    let had_root_properties = match out.get(&"properties".into()) {
        Some(JsonValue::Object(root_props)) => {
            for (name, prop_schema) in root_props.iter() {
                properties.push((name.clone(), vec![prop_schema.clone()]));
            }
            true
        }
        _ => false,
    };

    let mut required: Vec<JsonValue> = match out.get(&"required".into()) {
        Some(JsonValue::Array(req)) => req.clone(),
        _ => Vec::new(),
    };

    let mut all_branches_disallow_additional = !groups.is_empty();
    for branches in &groups {
        for branch in *branches {
            let JsonValue::Object(branch_fields) = branch else {
                continue;
            };
            if branch_fields.get(&"additionalProperties".into()) != Some(&JsonValue::Bool(false)) {
                all_branches_disallow_additional = false;
            }
            if let Some(JsonValue::Object(branch_props)) = branch_fields.get(&"properties".into()) {
                for (prop_name, prop_schema) in branch_props.iter() {
                    if let Some((_, existing)) =
                        properties.iter_mut().find(|(name, _)| name == prop_name)
                    {
                        let needle = ycoding_schema::stringify_json(prop_schema);
                        if !existing
                            .iter()
                            .any(|prior| ycoding_schema::stringify_json(prior) == needle)
                        {
                            existing.push(prop_schema.clone());
                        }
                    } else {
                        properties.push((prop_name.clone(), vec![prop_schema.clone()]));
                    }
                }
            }
        }
        if let Some(first_required) = branches
            .first()
            .and_then(|branch| get(branch, "required"))
            .and_then(json::array)
        {
            for req_name in first_required {
                if branches.iter().all(|branch| {
                    get(branch, "required")
                        .and_then(json::array)
                        .is_some_and(|req| req.contains(req_name))
                }) && !required.contains(req_name)
                {
                    required.push(req_name.clone());
                }
            }
        }
    }

    if !properties.is_empty() || had_root_properties {
        let mut merged = JsonObject::new();
        for (name, values) in properties {
            merged.insert(name, merge_property_variants(values));
        }
        out.insert("properties".into(), JsonValue::Object(merged));
    }
    if !required.is_empty() {
        out.insert("required".into(), JsonValue::Array(required));
    }
    if out.get(&"additionalProperties".into()).is_none() && all_branches_disallow_additional {
        out.insert("additionalProperties".into(), JsonValue::Bool(false));
    }

    Ok(JsonValue::Object(out))
}

fn build_forbidden_exclusion(forbidden: &[LosslessString]) -> JsonValue {
    if forbidden.len() == 1 {
        json::object([
            ("type", s("object")),
            (
                "required",
                JsonValue::Array(vec![JsonValue::String(forbidden[0].clone())]),
            ),
        ])
    } else {
        json::object([
            ("type", s("object")),
            (
                "anyOf",
                JsonValue::Array(
                    forbidden
                        .iter()
                        .map(|name| {
                            json::object([(
                                "required",
                                JsonValue::Array(vec![JsonValue::String(name.clone())]),
                            )])
                        })
                        .collect(),
                ),
            ),
        ])
    }
}

fn project_schema_node(
    node: &JsonValue,
    pointer: &str,
    depth: usize,
    ctx: &mut ProjectContext<'_>,
) -> Result<JsonValue, Error> {
    if depth > MAX_DEPTH {
        return Err(ctx.fail(pointer, "schema_depth_limit_exceeded"));
    }
    ctx.nodes += 1;
    if ctx.nodes > MAX_NODES {
        return Err(ctx.fail(pointer, "schema_node_limit_exceeded"));
    }
    let JsonValue::Object(fields) = node else {
        return Ok(node.clone());
    };

    let has_legacy_tuple_items = matches!(fields.get(&"items".into()), Some(JsonValue::Array(_)));
    if has_legacy_tuple_items && fields.get(&"prefixItems".into()).is_some() {
        return Err(ctx.fail(&push_pointer(pointer, "items"), "conflicting_tuple_items"));
    }

    let mut out = JsonObject::new();
    let mut forbidden_properties: Vec<LosslessString> = Vec::new();
    let mut legacy_additional_items: Option<JsonValue> = None;

    for (key, value) in fields.iter() {
        let key_str = key.as_str();
        match (key_str, value) {
            (Some("properties"), JsonValue::Object(props)) => {
                let props_ptr = push_pointer(pointer, "properties");
                let mut kept = JsonObject::new();
                for (prop_name, prop_schema) in props.iter() {
                    if matches!(prop_schema, JsonValue::Bool(false)) {
                        forbidden_properties.push(prop_name.clone());
                    } else {
                        let name_str = prop_name.as_str().unwrap_or("<non-utf8>");
                        let child_ptr = push_pointer(&props_ptr, name_str);
                        let projected =
                            project_schema_node(prop_schema, &child_ptr, depth + 1, ctx)?;
                        kept.insert(prop_name.clone(), projected);
                    }
                }
                if !kept.is_empty() || forbidden_properties.is_empty() {
                    out.insert(key.clone(), JsonValue::Object(kept));
                }
            }
            (Some("patternProperties"), JsonValue::Object(patterns)) => {
                let map_ptr = push_pointer(pointer, "patternProperties");
                let mut projected_map = JsonObject::new();
                for (pattern, subschema) in patterns.iter() {
                    let pat_str = pattern.as_str().unwrap_or("<non-utf8>");
                    let child_ptr = push_pointer(&map_ptr, pat_str);
                    if matches!(subschema, JsonValue::Bool(false)) {
                        return Err(ctx.fail(&child_ptr, "false_pattern_property_schema"));
                    }
                    let projected = project_schema_node(subschema, &child_ptr, depth + 1, ctx)?;
                    projected_map.insert(pattern.clone(), projected);
                }
                out.insert(key.clone(), JsonValue::Object(projected_map));
            }
            (Some("$defs" | "definitions" | "dependentSchemas"), JsonValue::Object(map)) => {
                let map_ptr = push_pointer(pointer, key_str.unwrap_or_default());
                let mut projected_map = JsonObject::new();
                for (entry_key, subschema) in map.iter() {
                    let entry_str = entry_key.as_str().unwrap_or("<non-utf8>");
                    let child_ptr = push_pointer(&map_ptr, entry_str);
                    let projected = project_schema_node(subschema, &child_ptr, depth + 1, ctx)?;
                    projected_map.insert(entry_key.clone(), projected);
                }
                out.insert(key.clone(), JsonValue::Object(projected_map));
            }
            (Some("allOf" | "anyOf" | "oneOf" | "prefixItems"), JsonValue::Array(items)) => {
                let arr_ptr = push_pointer(pointer, key_str.unwrap_or_default());
                let mut projected_items = Vec::with_capacity(items.len());
                for (index, item) in items.iter().enumerate() {
                    let child_ptr = format!("{arr_ptr}/{index}");
                    projected_items.push(project_schema_node(item, &child_ptr, depth + 1, ctx)?);
                }
                out.insert(key.clone(), JsonValue::Array(projected_items));
            }
            (Some("items"), JsonValue::Array(tuple_items)) => {
                let arr_ptr = push_pointer(pointer, "items");
                let mut projected_items = Vec::with_capacity(tuple_items.len());
                for (index, item) in tuple_items.iter().enumerate() {
                    let child_ptr = format!("{arr_ptr}/{index}");
                    projected_items.push(project_schema_node(item, &child_ptr, depth + 1, ctx)?);
                }
                out.insert("prefixItems".into(), JsonValue::Array(projected_items));
            }
            (Some("additionalItems"), _) if has_legacy_tuple_items => {
                let child_ptr = push_pointer(pointer, "additionalItems");
                let projected = match value {
                    JsonValue::Object(_) => project_schema_node(value, &child_ptr, depth + 1, ctx)?,
                    _ => value.clone(),
                };
                legacy_additional_items = Some(projected);
            }
            (
                Some(
                    "items"
                    | "if"
                    | "then"
                    | "else"
                    | "not"
                    | "additionalProperties"
                    | "additionalItems"
                    | "contains"
                    | "propertyNames"
                    | "unevaluatedProperties"
                    | "unevaluatedItems",
                ),
                JsonValue::Object(_),
            ) => {
                let child_ptr = push_pointer(pointer, key_str.unwrap_or_default());
                let projected = project_schema_node(value, &child_ptr, depth + 1, ctx)?;
                out.insert(key.clone(), projected);
            }
            _ => {
                out.insert(key.clone(), value.clone());
            }
        }
    }

    if let Some(rest_items) = legacy_additional_items {
        out.insert("items".into(), rest_items);
    }

    if !forbidden_properties.is_empty() {
        let exclusion = build_forbidden_exclusion(&forbidden_properties);
        if out.get(&"not".into()).is_none() {
            out.insert("not".into(), exclusion);
        } else {
            let guard = json::object([("not", exclusion)]);
            match out.get_mut(&"allOf".into()) {
                Some(JsonValue::Array(existing)) => existing.push(guard),
                None => {
                    out.insert("allOf".into(), JsonValue::Array(vec![guard]));
                }
                Some(_) => {
                    return Err(ctx.fail(&push_pointer(pointer, "allOf"), "non_array_all_of"));
                }
            }
        }
    }

    Ok(JsonValue::Object(out))
}

/// Independent Grok wire-schema validator.
/// Inspects every emitted function tool parameter schema and any structured-output
/// `text.format.schema` without sharing logic with the projection pass.
pub fn audit_request_body(body: &JsonValue) -> Vec<SchemaViolation> {
    let mut violations = Vec::new();
    if let Some(tools) = get(body, "tools").and_then(json::array) {
        for (index, tool) in tools.iter().enumerate() {
            if get(tool, "type").and_then(json::text) != Some("function") {
                continue;
            }
            let tool_name = get(tool, "name")
                .and_then(json::text)
                .map(ToOwned::to_owned);
            let Some(parameters) = get(tool, "parameters") else {
                violations.push(SchemaViolation {
                    tool_index: Some(index),
                    tool_name,
                    pointer: String::new(),
                    reason: "missing_parameters",
                });
                continue;
            };
            audit_schema_root(
                parameters,
                true,
                Some(index),
                tool_name.as_deref(),
                &mut violations,
            );
        }
    }
    if let Some(format) = get(body, "text").and_then(|text| get(text, "format"))
        && get(format, "type").and_then(json::text) == Some("json_schema")
        && let Some(schema) = get(format, "schema")
    {
        audit_schema_root(schema, false, None, None, &mut violations);
    }
    violations
}

pub fn validate_request_body(body: &JsonValue) -> Result<(), Error> {
    let violations = audit_request_body(body);
    if violations.is_empty() {
        return Ok(());
    }
    let summary: Vec<String> = violations
        .iter()
        .take(8)
        .map(SchemaViolation::format_safe)
        .collect();
    let extra = if violations.len() > summary.len() {
        format!(" (+{} more)", violations.len() - summary.len())
    } else {
        String::new()
    };
    Err(Error::invalid(format!(
        "Grok request schema rejected before dispatch: {}{extra}",
        summary.join("; ")
    )))
}

struct AuditContext<'a> {
    root: &'a JsonValue,
    tool_index: Option<usize>,
    tool_name: Option<&'a str>,
    nodes: usize,
    violations: &'a mut Vec<SchemaViolation>,
}

impl<'a> AuditContext<'a> {
    fn record(&mut self, pointer: String, reason: &'static str) {
        self.violations.push(SchemaViolation {
            tool_index: self.tool_index,
            tool_name: self.tool_name.map(ToOwned::to_owned),
            pointer,
            reason,
        });
    }
}

fn audit_schema_root(
    root: &JsonValue,
    require_object_root: bool,
    tool_index: Option<usize>,
    tool_name: Option<&str>,
    violations: &mut Vec<SchemaViolation>,
) {
    let mut ctx = AuditContext {
        root,
        tool_index,
        tool_name,
        nodes: 0,
        violations,
    };
    if ycoding_schema::stringify_json(root).len() > MAX_BYTES {
        ctx.record(String::new(), "schema_byte_limit_exceeded");
        return;
    }
    let JsonValue::Object(fields) = root else {
        ctx.record(String::new(), "non_object_schema_root");
        return;
    };
    if require_object_root {
        match fields.get(&"type".into()) {
            Some(JsonValue::String(kind)) if kind.as_str() == Some("object") => {}
            _ => {
                ctx.record("/type".into(), "non_object_or_nullable_tool_root");
            }
        }
        if fields.get(&"oneOf".into()).is_some() {
            ctx.record("/oneOf".into(), "top_level_one_of");
        }
        if fields.get(&"anyOf".into()).is_some() {
            ctx.record("/anyOf".into(), "top_level_any_of");
        }
        if fields.get(&"discriminator".into()).is_some() {
            ctx.record("/discriminator".into(), "top_level_discriminator");
        }
    }
    audit_schema_node(root, "", 0, &mut ctx);
}

fn audit_schema_node(node: &JsonValue, pointer: &str, depth: usize, ctx: &mut AuditContext<'_>) {
    if depth > MAX_DEPTH {
        ctx.record(pointer.to_owned(), "schema_depth_limit_exceeded");
        return;
    }
    ctx.nodes += 1;
    if ctx.nodes > MAX_NODES {
        ctx.record(pointer.to_owned(), "schema_node_limit_exceeded");
        return;
    }
    let JsonValue::Object(fields) = node else {
        return;
    };

    if let Some(ref_val) = fields.get(&"$ref".into()) {
        let ref_ptr = push_pointer(pointer, "$ref");
        match ref_val {
            JsonValue::String(target) => match target.as_str() {
                Some(path) if path == "#" || path.starts_with("#/") => {
                    if resolve_local_pointer(ctx.root, path).is_none() {
                        ctx.record(ref_ptr, "unresolved_ref");
                    }
                }
                _ => ctx.record(ref_ptr, "invalid_ref"),
            },
            _ => ctx.record(ref_ptr, "invalid_ref"),
        }
    }

    if let Some(props) = fields.get(&"properties".into())
        && let JsonValue::Object(map) = props
    {
        let props_ptr = push_pointer(pointer, "properties");
        for (key, value) in map.iter() {
            let key_str = key.as_str().unwrap_or("<non-utf8>");
            let child_ptr = push_pointer(&props_ptr, key_str);
            if matches!(value, JsonValue::Bool(false)) {
                ctx.record(child_ptr, "false_property_schema");
            } else {
                audit_schema_node(value, &child_ptr, depth + 1, ctx);
            }
        }
    }

    if let Some(patterns) = fields.get(&"patternProperties".into())
        && let JsonValue::Object(map) = patterns
    {
        let map_ptr = push_pointer(pointer, "patternProperties");
        for (key, value) in map.iter() {
            let key_str = key.as_str().unwrap_or("<non-utf8>");
            let child_ptr = push_pointer(&map_ptr, key_str);
            if matches!(value, JsonValue::Bool(false)) {
                ctx.record(child_ptr, "false_pattern_property_schema");
            } else {
                audit_schema_node(value, &child_ptr, depth + 1, ctx);
            }
        }
    }

    for keyword in ["$defs", "definitions", "dependentSchemas"] {
        if let Some(JsonValue::Object(map)) = fields.get(&keyword.into()) {
            let map_ptr = push_pointer(pointer, keyword);
            for (key, value) in map.iter() {
                let key_str = key.as_str().unwrap_or("<non-utf8>");
                let child_ptr = push_pointer(&map_ptr, key_str);
                audit_schema_node(value, &child_ptr, depth + 1, ctx);
            }
        }
    }

    if let Some(JsonValue::Array(values)) = fields.get(&"enum".into())
        && values.is_empty()
    {
        ctx.record(push_pointer(pointer, "enum"), "empty_enum");
    }

    for keyword in ["allOf", "anyOf", "oneOf", "prefixItems"] {
        if let Some(JsonValue::Array(values)) = fields.get(&keyword.into()) {
            let arr_ptr = push_pointer(pointer, keyword);
            if values.is_empty() {
                ctx.record(arr_ptr, "empty_combinator_or_tuple");
            } else {
                for (index, item) in values.iter().enumerate() {
                    let child_ptr = format!("{arr_ptr}/{index}");
                    audit_schema_node(item, &child_ptr, depth + 1, ctx);
                }
            }
        }
    }

    if let Some(items) = fields.get(&"items".into()) {
        let items_ptr = push_pointer(pointer, "items");
        match items {
            JsonValue::Array(_) => ctx.record(items_ptr, "legacy_tuple_items"),
            JsonValue::Object(_) => audit_schema_node(items, &items_ptr, depth + 1, ctx),
            _ => {}
        }
    }

    for keyword in [
        "if",
        "then",
        "else",
        "not",
        "additionalProperties",
        "additionalItems",
        "contains",
        "propertyNames",
        "unevaluatedProperties",
        "unevaluatedItems",
    ] {
        if let Some(child @ JsonValue::Object(_)) = fields.get(&keyword.into()) {
            let child_ptr = push_pointer(pointer, keyword);
            audit_schema_node(child, &child_ptr, depth + 1, ctx);
        }
    }
}

fn resolve_local_pointer<'a>(root: &'a JsonValue, pointer: &str) -> Option<&'a JsonValue> {
    if pointer == "#" {
        return Some(root);
    }
    let rest = pointer.strip_prefix("#/")?;
    let mut current = root;
    for raw_token in rest.split('/') {
        let token = unescape_pointer_token(raw_token)?;
        match current {
            JsonValue::Object(map) => {
                current = map.get(&LosslessString::from(token))?;
            }
            JsonValue::Array(items) => {
                let index = token.parse::<usize>().ok()?;
                current = items.get(index)?;
            }
            _ => return None,
        }
    }
    Some(current)
}

fn unescape_pointer_token(token: &str) -> Option<String> {
    let mut out = String::with_capacity(token.len());
    let mut chars = token.chars();
    while let Some(ch) = chars.next() {
        if ch == '~' {
            match chars.next() {
                Some('0') => out.push('~'),
                Some('1') => out.push('/'),
                _ => return None,
            }
        } else {
            out.push(ch);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        grok,
        llm::{Request, ResponseFormat, ToolDefinition},
        openai_responses,
        route::Route,
    };
    use ycoding_schema::{parse_json, stringify_json};

    fn goal_input_schema() -> JsonValue {
        parse_json(
            r#"{
              "type": "object",
              "properties": {
                "action": {"type": "string", "enum": ["get", "set", "update", "report", "rework", "complete", "stop", "clear"]},
                "text": {"type": "string", "pattern": "\\S"},
                "maxNoProgress": {"type": "integer", "minimum": 1, "maximum": 9007199254740991},
                "status": {"type": "string", "enum": ["active", "completed", "stopped"]},
                "unit": {"type": "string", "pattern": "\\S", "maxLength": 120},
                "reason": {"type": "string", "pattern": "\\S", "maxLength": 300},
                "state": {"type": "string", "enum": ["opened", "resolved"]},
                "evidence": {"type": "string", "pattern": "\\S", "maxLength": 300}
              },
              "required": ["action"],
              "allOf": [
                {
                  "if": {"properties": {"action": {"const": "set"}}},
                  "then": {
                    "required": ["text"],
                    "properties": {
                      "status": false,
                      "reason": false,
                      "unit": false,
                      "state": false,
                      "evidence": false
                    }
                  }
                },
                {
                  "if": {"properties": {"action": {"enum": ["set", "update"]}}},
                  "else": {"not": {"anyOf": [{"required": ["text"]}, {"required": ["maxNoProgress"]}]}}
                }
              ],
              "additionalProperties": false
            }"#,
        )
        .unwrap()
    }

    fn eval_simple_schema(schema: &serde_json::Value, instance: &serde_json::Value) -> bool {
        let Some(obj) = schema.as_object() else {
            return schema.as_bool().unwrap_or(true);
        };
        if let Some(ty) = obj.get("type").and_then(|v| v.as_str()) {
            let matches_type = match ty {
                "object" => instance.is_object(),
                "string" => instance.is_string(),
                "boolean" => instance.is_boolean(),
                "integer" => instance.as_i64().is_some() || instance.as_u64().is_some(),
                "array" => instance.is_array(),
                _ => true,
            };
            if !matches_type {
                return false;
            }
        }
        if let Some(req) = obj.get("required").and_then(|v| v.as_array())
            && let Some(inst) = instance.as_object()
        {
            for key in req {
                if let Some(k) = key.as_str()
                    && !inst.contains_key(k)
                {
                    return false;
                }
            }
        }
        if let Some(props) = obj.get("properties").and_then(|v| v.as_object())
            && let Some(inst) = instance.as_object()
        {
            for (k, sub) in props {
                if let Some(val) = inst.get(k)
                    && !eval_simple_schema(sub, val)
                {
                    return false;
                }
            }
        }
        if let Some(not_sub) = obj.get("not")
            && eval_simple_schema(not_sub, instance)
        {
            return false;
        }
        if let Some(any_of) = obj.get("anyOf").and_then(|v| v.as_array())
            && !any_of.iter().any(|sub| eval_simple_schema(sub, instance))
        {
            return false;
        }
        if let Some(all_of) = obj.get("allOf").and_then(|v| v.as_array())
            && !all_of.iter().all(|sub| eval_simple_schema(sub, instance))
        {
            return false;
        }
        true
    }

    #[test]
    fn grok_schema_contract_projects_goal_and_preserves_openai_baseline() {
        let original = goal_input_schema();
        let original_text = stringify_json(&original);
        let mut wires = Vec::new();
        for websocket in [false, true] {
            let route = grok::responses_route(websocket);
            let mut request = Request::new(route.model("grok-4.7"));
            request.messages = vec![crate::llm::Message::user("ping")];
            request.provider_options =
                Some(parse_json(r#"{"openai":{"reasoningEffort":"low"}}"#).unwrap());
            request.tools = vec![ToolDefinition {
                name: "goal".into(),
                description: "Manage the current autonomous goal".into(),
                input_schema: original.clone(),
                output_schema: None,
                cache: None,
                metadata: None,
                native: None,
            }];
            let prepared = route.prepare(&request).unwrap();
            assert_eq!(
                stringify_json(&request.tools[0].input_schema),
                original_text
            );
            let wire = if websocket {
                openai_responses::websocket_message(&prepared.wire_body).unwrap()
            } else {
                parse_json(&prepared.encoded_body).unwrap()
            };
            let violations = audit_request_body(&wire);
            assert!(
                violations.is_empty(),
                "websocket={websocket} violations={violations:?}"
            );
            let body: serde_json::Value = serde_json::from_str(&stringify_json(&wire)).unwrap();
            let then_branch = &body["tools"][0]["parameters"]["allOf"][0]["then"];
            assert_eq!(
                then_branch,
                &serde_json::json!({
                    "required": ["text"],
                    "not": {
                        "type": "object",
                        "anyOf": [
                            {"required": ["status"]},
                            {"required": ["reason"]},
                            {"required": ["unit"]},
                            {"required": ["state"]},
                            {"required": ["evidence"]}
                        ]
                    }
                })
            );
            assert_eq!(
                body["tools"][0]["parameters"]["additionalProperties"],
                serde_json::Value::Bool(false)
            );
            wires.push(body);
        }
        assert_eq!(wires[0]["tools"], wires[1]["tools"]);

        // OpenAI baseline remains unchanged and still emits the original false properties
        let openai = Route::openai_responses();
        let mut req = Request::new(openai.model("gpt-5.5"));
        req.tools = vec![ToolDefinition {
            name: "goal".into(),
            description: "Manage the current autonomous goal".into(),
            input_schema: original,
            output_schema: None,
            cache: None,
            metadata: None,
            native: None,
        }];
        let prepared = openai.prepare(&req).unwrap();
        let openai_wire = parse_json(&prepared.encoded_body).unwrap();
        let baseline_violations = audit_request_body(&openai_wire);
        assert_eq!(baseline_violations.len(), 5);
        let pointers: Vec<&str> = baseline_violations
            .iter()
            .map(|v| v.pointer.as_str())
            .collect();
        assert_eq!(
            pointers,
            vec![
                "/allOf/0/then/properties/status",
                "/allOf/0/then/properties/reason",
                "/allOf/0/then/properties/unit",
                "/allOf/0/then/properties/state",
                "/allOf/0/then/properties/evidence",
            ]
        );
    }

    #[test]
    fn grok_schema_contract_preserves_logical_equivalence_for_all_combinations() {
        let original_branch = parse_json(
            r#"{
                "required": ["text"],
                "properties": {
                    "status": false,
                    "reason": false,
                    "unit": false,
                    "state": false,
                    "evidence": false
                }
            }"#,
        )
        .unwrap();
        let projected_branch = project_tool_parameters(&original_branch, 0, Some("goal")).unwrap();
        let orig_v: serde_json::Value =
            serde_json::from_str(&stringify_json(&original_branch)).unwrap();
        let proj_v: serde_json::Value =
            serde_json::from_str(&stringify_json(&projected_branch)).unwrap();
        let keys = ["status", "reason", "unit", "state", "evidence"];
        for include_required in [false, true] {
            for mask in 0u8..32u8 {
                let mut map = serde_json::Map::new();
                if include_required {
                    map.insert("text".into(), serde_json::json!("ship it"));
                }
                for (bit, key) in keys.iter().enumerate() {
                    if (mask & (1 << bit)) != 0 {
                        map.insert((*key).into(), serde_json::json!("x"));
                    }
                }
                let instance = serde_json::Value::Object(map);
                assert_eq!(
                    eval_simple_schema(&orig_v, &instance),
                    eval_simple_schema(&proj_v, &instance),
                    "mismatch for include_required={include_required} mask={mask:05b}"
                );
            }
        }
        // Non-object values are preserved by the object guard in `not`
        for non_object in [
            serde_json::json!(null),
            serde_json::json!("text"),
            serde_json::json!(42),
            serde_json::json!([]),
        ] {
            assert_eq!(
                eval_simple_schema(&orig_v, &non_object),
                eval_simple_schema(&proj_v, &non_object)
            );
        }
    }

    #[test]
    fn grok_schema_contract_handles_mixed_properties_existing_not_and_literal_keywords() {
        let schema = parse_json(
            r#"{
                "type": "object",
                "properties": {
                    "keep": {"type": "string", "default": {"properties": {"x": false}}},
                    "not": {"type": "boolean", "const": false},
                    "drop_a": false,
                    "drop_b": false
                },
                "not": {"required": ["conflict"]},
                "additionalProperties": false
            }"#,
        )
        .unwrap();
        let projected = project_tool_parameters(&schema, 0, Some("mixed")).unwrap();
        let value: serde_json::Value = serde_json::from_str(&stringify_json(&projected)).unwrap();
        assert_eq!(
            value["properties"]["keep"]["default"]["properties"]["x"],
            false
        );
        assert_eq!(value["properties"]["not"]["const"], false);
        assert!(value["properties"].get("drop_a").is_none());
        assert!(value["properties"].get("drop_b").is_none());
        assert_eq!(value["not"], serde_json::json!({"required": ["conflict"]}));
        assert_eq!(
            value["allOf"][0],
            serde_json::json!({
                "not": {
                    "type": "object",
                    "anyOf": [
                        {"required": ["drop_a"]},
                        {"required": ["drop_b"]}
                    ]
                }
            })
        );
        assert_eq!(value["additionalProperties"], false);
    }

    #[test]
    fn grok_schema_contract_rejects_unrepresentable_and_structured_output_violations() {
        let route = grok::responses_route(false);
        // patternProperties: false fails closed before dispatch
        let mut req = Request::new(route.model("grok-4.7"));
        req.tools = vec![ToolDefinition {
            name: "bad_pattern".into(),
            description: "Bad pattern property".into(),
            input_schema: parse_json(r#"{"type":"object","patternProperties":{"^x-":false}}"#)
                .unwrap(),
            output_schema: None,
            cache: None,
            metadata: None,
            native: None,
        }];
        let err = route.prepare(&req).unwrap_err();
        assert!(err.message.contains("false_pattern_property_schema"));
        assert!(err.message.contains("/patternProperties/^x-"));

        // Unresolved $ref fails closed before dispatch
        let mut req = Request::new(route.model("grok-4.7"));
        req.tools = vec![ToolDefinition {
            name: "bad_ref".into(),
            description: "Unresolved ref".into(),
            input_schema: parse_json(
                r##"{"type":"object","properties":{"a":{"$ref":"#/$defs/Missing"}}}"##,
            )
            .unwrap(),
            output_schema: None,
            cache: None,
            metadata: None,
            native: None,
        }];
        let err = route.prepare(&req).unwrap_err();
        assert!(err.message.contains("unresolved_ref"));

        // Structured output `text.format.schema` with false property is rejected rather than silently weakened
        let mut req = Request::new(route.model("grok-4.7"));
        req.response_format = Some(ResponseFormat::Json(
            parse_json(r#"{"type":"object","properties":{"forbidden":false}}"#).unwrap(),
        ));
        let err = route.prepare(&req).unwrap_err();
        assert!(err.message.contains("text.format.schema"));
        assert!(err.message.contains("false_property_schema"));

        // Legacy tuple `items` array is projected to Draft 2020-12 `prefixItems`
        let mut req = Request::new(route.model("grok-4.7"));
        req.tools = vec![ToolDefinition {
            name: "tuple_tool".into(),
            description: "Tuple items".into(),
            input_schema: parse_json(
                r#"{"type":"object","properties":{"pair":{"type":"array","items":[{"type":"string"},{"type":"integer"}],"additionalItems":false}}}"#,
            )
            .unwrap(),
            output_schema: None,
            cache: None,
            metadata: None,
            native: None,
        }];
        let prepared = route.prepare(&req).unwrap();
        let body: serde_json::Value = serde_json::from_str(&prepared.encoded_body).unwrap();
        let pair = &body["tools"][0]["parameters"]["properties"]["pair"];
        assert_eq!(pair["prefixItems"].as_array().unwrap().len(), 2);
        assert_eq!(pair["items"], false);
    }

    #[test]
    fn grok_schema_contract_flattens_top_level_one_of_and_discriminator() {
        let route = grok::responses_route(false);
        let skill_schema = parse_json(
            r#"{
                "type": "object",
                "properties": {
                    "id": {"type": "string"},
                    "server": {"type": "string", "minLength": 1},
                    "uri": {"type": "string", "minLength": 1},
                    "resource": {"type": "string"}
                },
                "oneOf": [
                    {"required": ["id"], "not": {"anyOf": [{"required": ["server"]}, {"required": ["uri"]}]}},
                    {"required": ["server", "uri"], "not": {"required": ["id"]}}
                ],
                "additionalProperties": false
            }"#,
        )
        .unwrap();
        let worktree_schema = parse_json(
            r#"{
                "oneOf": [
                    {"type": "object", "properties": {"action": {"type": "string", "const": "list"}}, "required": ["action"], "additionalProperties": false},
                    {"type": "object", "properties": {"action": {"type": "string", "const": "create"}, "name": {"type": "string"}}, "required": ["action", "name"], "additionalProperties": false}
                ],
                "discriminator": {"propertyName": "action"}
            }"#,
        )
        .unwrap();
        let mut req = Request::new(route.model("grok-4.7"));
        req.tools = vec![
            ToolDefinition {
                name: "skill".into(),
                description: "Load a skill".into(),
                input_schema: skill_schema,
                output_schema: None,
                cache: None,
                metadata: None,
                native: None,
            },
            ToolDefinition {
                name: "worktree".into(),
                description: "Manage worktrees".into(),
                input_schema: worktree_schema,
                output_schema: None,
                cache: None,
                metadata: None,
                native: None,
            },
        ];
        let prepared = route.prepare(&req).unwrap();
        let wire = parse_json(&prepared.encoded_body).unwrap();
        let violations = audit_request_body(&wire);
        assert!(violations.is_empty(), "violations={violations:?}");

        let body: serde_json::Value = serde_json::from_str(&prepared.encoded_body).unwrap();
        let skill_params = &body["tools"][0]["parameters"];
        assert_eq!(skill_params["type"], "object");
        assert!(skill_params.get("oneOf").is_none());
        assert!(skill_params["properties"].get("id").is_some());
        assert!(skill_params["properties"].get("server").is_some());
        assert!(skill_params["properties"].get("uri").is_some());
        assert!(skill_params["properties"].get("resource").is_some());
        assert_eq!(skill_params["additionalProperties"], false);

        let worktree_params = &body["tools"][1]["parameters"];
        assert_eq!(worktree_params["type"], "object");
        assert!(worktree_params.get("oneOf").is_none());
        assert!(worktree_params.get("discriminator").is_none());
        assert_eq!(
            worktree_params["properties"]["action"],
            serde_json::json!({"type": "string", "enum": ["list", "create"]})
        );
        assert_eq!(
            worktree_params["properties"]["name"],
            serde_json::json!({"type": "string"})
        );
        assert_eq!(worktree_params["required"], serde_json::json!(["action"]));
        assert_eq!(worktree_params["additionalProperties"], false);

        // Independent auditor flags unprojected top-level oneOf and discriminator
        let raw_body = parse_json(
            r#"{
                "tools": [
                    {
                        "type": "function",
                        "name": "worktree",
                        "parameters": {
                            "type": "object",
                            "oneOf": [{"type": "object", "properties": {"action": {"const": "list"}}}],
                            "discriminator": {"propertyName": "action"}
                        }
                    }
                ]
            }"#,
        )
        .unwrap();
        let raw_violations = audit_request_body(&raw_body);
        let reasons: Vec<&str> = raw_violations.iter().map(|v| v.reason).collect();
        assert!(reasons.contains(&"top_level_one_of"), "reasons={reasons:?}");
        assert!(
            reasons.contains(&"top_level_discriminator"),
            "reasons={reasons:?}"
        );
    }
}
