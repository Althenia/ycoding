use super::{empty, prompts};
use crate::resources::{
    config::Roots,
    discovery::{Error, markdown},
};
use std::path::Path;
use ycoding_schema::{DomainDecode, JsonValue, agent, permission, session_scope::Scope};

pub fn catalog(roots: &Roots, scope: Scope) -> Result<Vec<agent::Info>, Error> {
    catalog_with_repository(roots, scope, None)
}

pub fn catalog_with_repository(
    roots: &Roots,
    scope: Scope,
    repository: Option<&Path>,
) -> Result<Vec<agent::Info>, Error> {
    let prompt = |name: &str| prompts::load(&roots.config, repository, name);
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
        ("GSD", include_str!("prompts/GSD.md")),
        ("architech", include_str!("prompts/architech.md")),
        ("god", include_str!("prompts/god.md")),
        ("yangi", include_str!("prompts/yangi.md")),
        ("occam", include_str!("prompts/occam.md")),
        ("omoikane", include_str!("prompts/omoikane.md")),
        ("wittgenstein", include_str!("prompts/wittgenstein.md")),
        ("zeus", include_str!("prompts/zeus.md")),
    ] {
        let source = prompt(&format!("{id}.md"))?;
        let source = markdown::parse(&source).map_err(|error| Error::Invalid(error.to_string()))?;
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
        agent.system = Some(
            if scope == Scope::Standalone {
                let base = source.content.trim();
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
                [
                    project.as_str(),
                    source.content.trim(),
                    notice.as_str(),
                    main.as_str(),
                ]
                .join("\n\n")
            } else {
                [project.as_str(), source.content.trim(), child.as_str()].join("\n\n")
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
    btw.system = Some(prompt("btw.md")?.into());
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
        ("yolo-permission", "Yolo Permission"),
        ("yolo-guardrail", "Yolo Guardrail"),
        ("yolo-answer", "Yolo Answer"),
        ("summary", "Summary"),
    ] {
        let mut agent = empty(id.into());
        agent.name = name.into();
        agent.mode = "primary".into();
        agent.hidden = true;
        agent.system = Some(prompt(&format!("{id}.md"))?.into());
        agent.permissions.extend(defaults.iter().cloned());
        agent.permissions.push(rule("*", "*", "deny"));
        agents.push(agent);
    }
    Ok(agents)
}

fn defaults(data: &Path, tmp: &Path) -> Result<Vec<permission::Rule>, Error> {
    let data = data.join("*");
    let temporary = tmp.join("*");
    Ok(vec![
        rule("*", "*", "allow"),
        rule("chatgpt_*", "*", "ask"),
        rule("claude_*", "*", "ask"),
        rule("browser_script", "*", "ask"),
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
    ])
}

fn rule(action: &str, resource: &str, effect: &str) -> permission::Rule {
    permission::Rule {
        action: action.into(),
        resource: resource.into(),
        effect: permission::Effect(effect.into()),
    }
}
