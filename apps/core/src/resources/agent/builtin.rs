use super::{empty, prompts};
use crate::resources::{
    config::Roots,
    discovery::{Error, markdown},
};
use std::path::Path;
use ycoding_schema::{
    DomainDecode, DomainEncode, JsonValue, agent, permission, session_scope::Scope,
};

pub fn catalog(roots: &Roots, scope: Scope) -> Result<Vec<agent::Info>, Error> {
    catalog_with_repository(roots, scope, None)
}

pub fn catalog_with_repository(
    roots: &Roots,
    scope: Scope,
    repository: Option<&Path>,
) -> Result<Vec<agent::Info>, Error> {
    let prompt = |name: &str| prompts::load(&roots.config, repository, name);
    let role = |name: &str| prompts::role_document(&roots.config, repository, name);
    let project = prompt("project.md")?;
    let main = prompt("main.md")?;
    let notice = prompt("notice.md")?;
    let child = prompt("child.md")?;
    let standalone = if scope == Scope::Standalone {
        prompt("standalone.md")?
    } else {
        String::new()
    };
    let defaults = defaults(&roots.data, &roots.tmp)?;
    let mut agents = Vec::new();
    for (id, metadata) in [
        ("GSD", include_str!("agents/GSD.md")),
        ("architech", include_str!("agents/architech.md")),
        ("god", include_str!("agents/god.md")),
        ("yangi", include_str!("agents/yangi.md")),
        ("occam", include_str!("agents/occam.md")),
        ("omoikane", include_str!("agents/omoikane.md")),
        ("wittgenstein", include_str!("agents/wittgenstein.md")),
        ("zeus", include_str!("agents/zeus.md")),
    ] {
        let source = role(&format!("{id}.md"))?;
        let metadata = markdown::parse(metadata)
            .expect("embedded agent Markdown")
            .data
            .fields(&["description", "mode", "color", "request"])
            .expect("embedded agent metadata");
        let mut agent = empty(id.into());
        agent.name = format!("{}{}", id[..1].to_uppercase(), &id[1..]).into();
        agent.description = metadata
            .get(&"description".into())
            .map(|v| ycoding_schema::LosslessString::decode(v).expect("embedded description"));
        agent.mode =
            ycoding_schema::LosslessString::decode(metadata.get(&"mode".into()).expect("mode"))
                .expect("embedded mode");
        agent.color = metadata
            .get(&"color".into())
            .map(|v| agent::Color::decode(v).expect("embedded color"));
        let JsonValue::Object(request) = metadata.get(&"request".into()).expect("request") else {
            unreachable!()
        };
        agent.request.body =
            ycoding_schema::provider::Settings::decode(request.get(&"body".into()).expect("body"))
                .expect("embedded request body");
        apply_role_metadata(&mut agent, &source)?;
        let body = source.content.trim();
        agent.system = Some(
            if scope == Scope::Standalone {
                let base = body;
                let end = base
                    .char_indices()
                    .find_map(|(index, character)| {
                        (character.is_whitespace()
                            && matches!(base[..index].chars().next_back(), Some('.' | '!' | '?')))
                        .then_some(index)
                    })
                    .unwrap_or(base.len());
                format!("{}\n\n{}", &base[..end], standalone)
            } else if agent.mode == "primary".into() {
                [project.as_str(), body, notice.as_str(), main.as_str()].join("\n\n")
            } else {
                [project.as_str(), body, child.as_str()].join("\n\n")
            }
            .into(),
        );
        agent.permissions = defaults.clone();
        agent
            .permissions
            .extend(if agent.mode == "subagent".into() {
                vec![rule("subagent", "*", "deny"), rule("shell", "*", "allow")]
            } else {
                vec![
                    rule("question", "*", "allow"),
                    rule("plan_enter", "*", "allow"),
                    rule("shell", "*", "allow"),
                ]
            });
        agents.push(agent);
    }
    let mut btw = empty("btw".into());
    btw.name = "BTW".into();
    btw.mode = "subagent".into();
    let source = role("btw.md")?;
    apply_role_metadata(&mut btw, &source)?;
    btw.system = Some(source.content.into());
    btw.permissions.extend(defaults.iter().cloned());
    btw.permissions.extend([
        rule("read", "*", "allow"),
        rule("grep", "*", "allow"),
        rule("glob", "*", "allow"),
        rule("webfetch", "*", "allow"),
        rule("websearch", "*", "allow"),
        rule("question", "*", "allow"),
        rule("edit", "*", "ask"),
        rule("write", "*", "ask"),
        rule("patch", "*", "ask"),
        rule("shell", "*", "ask"),
        rule("worktree", "*", "ask"),
        rule("subagent", "*", "deny"),
    ]);
    btw.permissions.extend(defaults[4..7].iter().cloned());
    agents.push(btw);
    for (id, name) in [
        ("compaction", "Compaction"),
        ("title", "Title"),
        ("goal", "Goal"),
        ("prediction", "Prediction"),
        ("prompt", "Prompt"),
        ("decision", "Decision"),
        ("auto", "Auto"),
        ("summary", "Summary"),
    ] {
        let mut agent = empty(id.into());
        agent.name = name.into();
        agent.mode = "primary".into();
        agent.hidden = true;
        let source = role(&format!("{id}.md"))?;
        apply_role_metadata(&mut agent, &source)?;
        agent.system = Some(source.content.into());
        agent.permissions.extend(defaults.iter().cloned());
        agent.permissions.push(rule("*", "*", "deny"));
        agents.push(agent);
    }
    Ok(agents)
}

pub(crate) fn apply_role_metadata(
    agent: &mut agent::Info,
    prompt: &markdown::Markdown,
) -> Result<(), Error> {
    if !prompts::is_builtin_role(&prompt.data) {
        // Unmarked files remain ordinary agent overrides in the config layers.
        return Ok(());
    }
    let fields = prompt
        .data
        .fields(&["description", "mode", "color", "hidden", "request"])
        .map_err(|error| Error::Invalid(error.to_string()))?;
    if let Some(mode) = fields.get(&"mode".into())
        && !matches!(mode, JsonValue::String(mode) if matches!(mode.as_str(), Some("primary" | "subagent" | "all")))
    {
        return Err(Error::Invalid(format!(
            "agents/{}.md: mode must be primary, subagent, or all",
            agent.id.as_str().unwrap_or_default()
        )));
    }
    let JsonValue::Object(mut encoded) = agent.encode() else {
        unreachable!()
    };
    for key in ["description", "mode", "color", "hidden"] {
        if let Some(value) = fields.get(&key.into()) {
            encoded.insert(key.into(), value.clone());
        }
    }
    if let Some(request) = fields.get(&"request".into()) {
        let request = crate::resources::discovery::object(request)?;
        for (key, target) in [
            ("settings", &mut agent.request.settings.0),
            ("headers", &mut agent.request.headers),
            ("body", &mut agent.request.body.0),
        ] {
            if let Some(values) = request.get(&key.into()) {
                for (name, value) in crate::resources::discovery::object(values)?.iter() {
                    target.insert(name.clone(), value.clone());
                }
            }
        }
        encoded.insert("request".into(), agent.request.encode());
    }
    *agent = agent::Info::decode(&JsonValue::Object(encoded))?;
    Ok(())
}

fn defaults(data: &Path, tmp: &Path) -> Result<Vec<permission::Rule>, Error> {
    let data = data.join("*");
    let temporary = tmp.join("*");
    Ok(vec![
        rule("*", "*", "allow"),
        rule("chatgpt_*", "*", "ask"),
        rule("claude_*", "*", "ask"),
        rule("browser_script", "*", "ask"),
        rule("browser_irreversible", "*", "ask"),
        rule("sandbox_escalation", "*", "ask"),
        rule("external_directory", "*", "ask"),
        rule(
            "external_directory",
            data.to_str()
                .ok_or_else(|| Error::InvalidPath(data.clone()))?,
            "allow",
        ),
        rule(
            "external_directory",
            temporary
                .to_str()
                .ok_or_else(|| Error::InvalidPath(temporary.clone()))?,
            "allow",
        ),
        rule("question", "*", "deny"),
        rule("plan_enter", "*", "deny"),
        rule("plan_exit", "*", "deny"),
        rule("read", "*", "allow"),
        rule("read", "*.env", "ask"),
        rule("read", "*.env.*", "ask"),
        rule("read", "*.env.example", "allow"),
        rule("lsp_server", "project:*", "ask"),
        rule("lsp_command", "*", "ask"),
    ])
}

fn rule(action: &str, resource: &str, effect: &str) -> permission::Rule {
    permission::Rule {
        action: action.into(),
        resource: resource.into(),
        effect: permission::Effect(effect.into()),
    }
}
