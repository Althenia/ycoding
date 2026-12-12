mod paths;
mod service;
mod shell;
pub use paths::{dirname, resolve, within};
pub use service::{
    Admission, CustomLayers, DeferredReview, Error, Guardrails, Input, Limits, Reservation,
    Settings, Snapshot,
};

use crate::{
    resources::discovery::markdown,
    tools::policy::{Effect, wildcard},
};
use paths::{temporary, text};
use ycoding_schema::{DomainDecode, JsonValue, LosslessString, guardrail};

pub(crate) fn is_whitespace(unit: u16) -> bool {
    paths::whitespace(unit)
}

#[derive(Clone, Debug)]
pub struct Paths {
    pub workdir: LosslessString,
    pub project: LosslessString,
    pub home: LosslessString,
    pub tmpdir: Option<LosslessString>,
    pub trusted_paths: Vec<LosslessString>,
}

#[derive(Clone, Debug, Default)]
pub struct CustomLayer {
    pub rules: guardrail::Ruleset,
    pub invalid_files: Vec<LosslessString>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Evaluation {
    pub effect: Effect,
    pub rule_ids: Vec<LosslessString>,
    pub reason: Option<LosslessString>,
}

impl Evaluation {
    fn allow() -> Self {
        Self {
            effect: Effect::Allow,
            rule_ids: vec![],
            reason: None,
        }
    }
    fn rule(rule: &guardrail::Rule) -> Self {
        Self {
            effect: match rule.decision {
                guardrail::RuleDecision::Allow => Effect::Allow,
                guardrail::RuleDecision::Ask => Effect::Ask,
                guardrail::RuleDecision::Deny => Effect::Deny,
            },
            rule_ids: vec![rule.id.clone()],
            reason: Some(rule.reason.clone()),
        }
    }
}

pub const DEFAULT_RULES: [(&str, &str); 10] = [
    (
        "destructive-git.md",
        include_str!("defaults/destructive-git.md"),
    ),
    ("force-push.md", include_str!("defaults/force-push.md")),
    (
        "destructive-sql.md",
        include_str!("defaults/destructive-sql.md"),
    ),
    (
        "home-root-deletion.md",
        include_str!("defaults/home-root-deletion.md"),
    ),
    (
        "dangerous-removal.md",
        include_str!("defaults/dangerous-removal.md"),
    ),
    (
        "remote-code-and-exfiltration.md",
        include_str!("defaults/remote-code-and-exfiltration.md"),
    ),
    (
        "inline-script-execution.md",
        include_str!("defaults/inline-script-execution.md"),
    ),
    (
        "shell-substitution-and-redirection.md",
        include_str!("defaults/shell-substitution-and-redirection.md"),
    ),
    (
        "privilege-and-system-mutation.md",
        include_str!("defaults/privilege-and-system-mutation.md"),
    ),
    (
        "dangerous-sed.md",
        include_str!("defaults/dangerous-sed.md"),
    ),
];

pub const INVALID_CONFIGURATION: &str = "configuration.invalid";

const READ_ONLY_ACTIONS: [&str; 5] = ["read", "glob", "grep", "webfetch", "websearch"];

pub fn classify(action: &str, resources: &[LosslessString], custom: &[CustomLayer]) -> Evaluation {
    custom
        .iter()
        .find_map(|layer| {
            let mut rules = layer
                .rules
                .iter()
                .enumerate()
                .filter(|(_, rule)| {
                    rule.actions
                        .iter()
                        .any(|pattern| wildcard(&action.into(), pattern))
                        && resources.iter().any(|resource| {
                            rule.resources
                                .iter()
                                .any(|pattern| wildcard(resource, pattern))
                        })
                })
                .collect::<Vec<_>>();
            rules.sort_by(|left, right| {
                right
                    .1
                    .priority
                    .cmp(&left.1.priority)
                    .then(left.0.cmp(&right.0))
            });
            let first = rules.first().map(|(_, rule)| *rule);
            if let Some(rule) = first.filter(|rule| rule.decision == guardrail::RuleDecision::Deny)
            {
                return Some(Evaluation::rule(rule));
            }
            if !layer.invalid_files.is_empty() && !READ_ONLY_ACTIONS.contains(&action) {
                let mut reason = text("Invalid guardrail configuration: ");
                for (index, file) in layer.invalid_files.iter().enumerate() {
                    if index != 0 {
                        reason.extend(text(", "));
                    }
                    reason.extend(file.code_units());
                }
                return Some(Evaluation {
                    effect: Effect::Ask,
                    rule_ids: vec![INVALID_CONFIGURATION.into()],
                    reason: Some(LosslessString::from_utf16(reason)),
                });
            }
            first.map(Evaluation::rule)
        })
        .unwrap_or_else(Evaluation::allow)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct InvalidRule;

pub fn parse_rule(content: &str) -> Result<Option<guardrail::Rule>, InvalidRule> {
    let markdown = markdown::parse(content).map_err(|_| InvalidRule)?;
    if markdown.data.get("enabled") == Some(&markdown::Value::Bool(false)) {
        return Ok(None);
    }
    let mut rule = markdown
        .data
        .fields(&[
            "id",
            "decision",
            "actions",
            "resources",
            "reason",
            "priority",
        ])
        .map_err(|_| InvalidRule)?;
    rule.insert("source".into(), JsonValue::String("custom".into()));
    if rule.get(&"priority".into()).is_none() {
        rule.insert("priority".into(), JsonValue::Number(0.0));
    }
    guardrail::Rule::decode(&JsonValue::Object(rule))
        .map(Some)
        .map_err(|_| InvalidRule)
}

pub fn read_only_shell(command: &LosslessString) -> bool {
    shell::read_only(command)
}

pub fn shell_file_targets(command: &LosslessString, paths: &Paths) -> Vec<LosslessString> {
    let workdir = resolve(&paths.workdir, &paths.workdir, paths);
    let mut targets: Vec<LosslessString> = Vec::new();
    for operation in shell::workdirs(command, paths) {
        let invocation = shell::executable(&operation.segment.tokens);
        let cd = invocation
            .as_ref()
            .filter(|(name, _)| name.as_str() == Some("cd"));
        let mut candidates = vec![operation.workdir.clone()];
        if cd.is_some_and(|(_, args)| args.is_empty()) {
            candidates.push(paths.home.clone());
        }
        candidates.extend(
            shell::operands(
                &operation.segment.tokens,
                &operation.segment.heredoc_bodies,
                true,
            )
            .iter()
            .map(|value| resolve(value, &operation.workdir, paths)),
        );
        for target in candidates {
            if target != workdir
                && !within(&target, &"/dev".into())
                && !temporary(&target, &paths.workdir, paths)
                && !targets.contains(&target)
            {
                targets.push(target);
            }
        }
    }
    targets
}

pub(crate) use service::{redact_value, redacted_escalation};
