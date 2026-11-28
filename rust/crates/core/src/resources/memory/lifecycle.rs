use super::{
    Error, edit,
    format::{self, Concept},
    okf::{self, Diagnostic, Level, Status, diagnostic},
};
use chrono::{DateTime, Utc};
use std::collections::BTreeSet;
use yaml_rust2::Yaml;

pub fn producer() -> String {
    format!("ycoding/{}", env!("CARGO_PKG_VERSION"))
}

pub struct Authoring<'a> {
    pub now: DateTime<Utc>,
    pub allow_human_actor: bool,
    pub before: Option<&'a Concept>,
    pub others: &'a [Concept],
}
pub struct Draft {
    pub content: String,
    pub duplicate_of: Option<String>,
    pub advice: Vec<Diagnostic>,
}

pub fn prepare(id: &str, content: &str, authoring: &Authoring<'_>) -> Result<Draft, Error> {
    format::require_id(id)?;
    let proposed = format::parse(id, content, authoring.now)?;
    if let Some(reason) = credential(content) {
        return Err(Error::Rejected(reason));
    }
    if super::experience::is(&proposed.summary.meta.type_) {
        super::experience::validate_body(&proposed)?;
    }
    guard_trust(&proposed, authoring)?;
    let content = match authoring.before {
        Some(before) => edit::preserve_extensions(&before.content, content)
            .ok_or(Error::Rejected("extension-preservation-ambiguous"))?,
        None => content.to_owned(),
    };
    if let Some(reason) = credential(&content) {
        return Err(Error::Rejected(reason));
    }
    let proposed = format::parse(id, &content, authoring.now)?;
    guard_trust(&proposed, authoring)?;
    let content = stamp(&content, &proposed, authoring)?;
    let duplicate_of = match authoring.before {
        Some(_) => None,
        None => duplicate(&proposed, authoring.others),
    };
    let finished = format::parse(id, &content, authoring.now)?;
    let mut advice = super::templates::advise(&finished);
    advice.extend(exposure(&content));
    Ok(Draft {
        content,
        duplicate_of,
        advice,
    })
}

fn guard_trust(proposed: &Concept, authoring: &Authoring<'_>) -> Result<(), Error> {
    let known = authoring
        .before
        .map(|before| before.summary.meta.verified.clone())
        .unwrap_or_default();
    for event in &proposed.summary.meta.verified {
        if known.contains(event) {
            continue;
        }
        if !(authoring.allow_human_actor && okf::is_human(&event.by) && event.at <= authoring.now) {
            return Err(Error::Rejected("verified-requires-evidence"));
        }
    }
    let mut previous = authoring
        .before
        .map(|before| okf::items(&before.doc.yaml["verified"]))
        .unwrap_or_default();
    for event in okf::items(&proposed.doc.yaml["verified"]) {
        let Some(by) = event["by"].as_str().filter(|by| okf::claims_human(by)) else {
            continue;
        };
        if let Some(index) = previous
            .iter()
            .position(|old| old["by"] == event["by"] && old["at"] == event["at"])
        {
            previous.remove(index);
            continue;
        }
        if !authoring.allow_human_actor {
            return Err(Error::Rejected("human-actor-unconfirmed"));
        }
        if !okf::is_human(by) {
            return Err(Error::Rejected("human-actor-malformed"));
        }
    }
    let previous_by = authoring
        .before
        .and_then(|before| before.summary.meta.generated.as_ref())
        .map(|generated| generated.by.as_str());
    let claimed = proposed
        .summary
        .meta
        .generated
        .as_ref()
        .map(|generated| generated.by.as_str())
        .into_iter()
        .chain(
            proposed
                .summary
                .meta
                .verified
                .iter()
                .map(|event| event.by.as_str()),
        )
        .filter(|by| okf::claims_human(by));
    for by in claimed {
        let existing = previous_by == Some(by)
            || authoring.before.is_some_and(|before| {
                before
                    .summary
                    .meta
                    .verified
                    .iter()
                    .any(|event| event.by == by)
            });
        if !existing && !authoring.allow_human_actor {
            return Err(Error::Rejected("human-actor-unconfirmed"));
        }
        if !okf::is_human(by) {
            return Err(Error::Rejected("human-actor-malformed"));
        }
    }
    Ok(())
}

fn without_stamps(concept: &Concept) -> Yaml {
    match &concept.doc.yaml {
        Yaml::Hash(map) => Yaml::Hash(
            map.iter()
                .filter(|(key, _)| !matches!(key.as_str(), Some("generated" | "verified")))
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect(),
        ),
        other => other.clone(),
    }
}
fn same_meaning(left: &Concept, right: &Concept) -> bool {
    without_stamps(left) == without_stamps(right) && left.body == right.body
}

fn stamp(content: &str, proposed: &Concept, authoring: &Authoring<'_>) -> Result<String, Error> {
    let changed = authoring
        .before
        .is_some_and(|before| !same_meaning(before, proposed));
    if changed
        && authoring.before.is_some_and(|before| {
            proposed.summary.meta.verified.iter().any(|event| {
                before.summary.meta.verified.contains(event) && event.at >= authoring.now
            })
        })
    {
        return Err(Error::Rejected("verification-not-older-than-edit"));
    }
    let human_authored = authoring.allow_human_actor
        && proposed
            .summary
            .meta
            .generated
            .as_ref()
            .is_some_and(|generated| okf::is_human(&generated.by));
    if human_authored && (authoring.before.is_none() || changed) {
        let at = proposed
            .summary
            .meta
            .generated
            .as_ref()
            .and_then(|generated| generated.at);
        return match at.filter(|_| !changed) {
            Some(_) => Ok(content.into()),
            None => set_generated(
                content,
                &proposed
                    .summary
                    .meta
                    .generated
                    .as_ref()
                    .map(|generated| generated.by.clone())
                    .unwrap_or_default(),
                authoring.now,
            ),
        };
    }
    let preserved = authoring
        .before
        .filter(|before| same_meaning(before, proposed));
    match preserved {
        Some(before) if before.doc.yaml["generated"] != proposed.doc.yaml["generated"] => {
            let generated = before
                .summary
                .meta
                .generated
                .as_ref()
                .ok_or(Error::Rejected("extension-preservation-ambiguous"))?;
            let at = generated
                .at
                .ok_or(Error::Rejected("extension-preservation-ambiguous"))?;
            set_generated(content, &generated.by, at)
        }
        Some(before) => match edit::key_text(&before.content, "generated") {
            Some(text) => edit::set_key(content, "generated", &text).ok_or(Error::InvalidYaml),
            None => edit::remove_key(content, "generated").ok_or(Error::InvalidYaml),
        },
        None => set_generated(content, &producer(), authoring.now),
    }
}
fn set_generated(content: &str, by: &str, now: DateTime<Utc>) -> Result<String, Error> {
    edit::stamp_generated(content, by, now)
        .ok_or(Error::Rejected("extension-preservation-ambiguous"))
}

fn duplicate(proposed: &Concept, others: &[Concept]) -> Option<String> {
    let meta = &proposed.summary.meta;
    let title = meta.title.as_deref().map(okf::normalize);
    let tokens = format::words(&proposed.body).ok()?;
    others
        .iter()
        .filter(|other| other.summary.meta.status.current())
        .find(|other| {
            let theirs = &other.summary.meta;
            let same_title = title.is_some()
                && theirs.title.as_deref().map(okf::normalize) == title
                && theirs.type_.eq_ignore_ascii_case(&meta.type_);
            same_title || {
                let other_tokens = format::words(&other.body).unwrap_or_default();
                let union = tokens.union(&other_tokens).count();
                tokens.len() >= 8
                    && union > 0
                    && tokens.intersection(&other_tokens).count() * 100 >= union * 90
            }
        })
        .map(|other| other.summary.id.clone())
}

pub fn deprecate(content: &str, replacement: Option<&str>) -> Result<String, Error> {
    let marked =
        edit::set_key(content, "status", "status: deprecated").ok_or(Error::InvalidYaml)?;
    match replacement {
        Some(id) => edit::set_key(
            &marked,
            "superseded_by",
            &format!("superseded_by: {}", edit::quote(&format!("/{id}.md"))),
        ),
        None => edit::remove_key(&marked, "superseded_by"),
    }
    .ok_or(Error::InvalidYaml)
}

pub fn supersession_chain(start: &str, concepts: &[Concept]) -> BTreeSet<String> {
    let mut seen = BTreeSet::new();
    let mut at = start.to_owned();
    while seen.insert(at.clone()) {
        let next = concepts
            .iter()
            .find(|concept| concept.summary.id == at)
            .filter(|concept| concept.summary.meta.status == Status::Deprecated)
            .and_then(|concept| concept.summary.meta.superseded_by.as_deref())
            .and_then(|target| {
                let paths = concepts
                    .iter()
                    .map(|c| format!("{}.md", c.summary.id))
                    .collect::<BTreeSet<_>>();
                okf::View {
                    paths: &paths,
                    legacy_root_fallback: false,
                }
                .concept_for(&format!("{at}.md"), target, true)
            });
        match next {
            Some(next) => at = next,
            None => break,
        }
    }
    seen
}

fn credential(content: &str) -> Option<&'static str> {
    let boundary = |c: char| !(c.is_ascii_alphanumeric() || c == '_');
    let run = |prefix: &str, minimum: usize, accepts: fn(char) -> bool| {
        content.match_indices(prefix).any(|(at, _)| {
            let before = content[..at].chars().next_back();
            before.is_none_or(boundary)
                && content[at + prefix.len()..]
                    .chars()
                    .take_while(|c| accepts(*c))
                    .count()
                    >= minimum
        })
    };
    let token = |c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '-');
    if content.contains("-----BEGIN") && content.contains("PRIVATE KEY-----") {
        Some("credential-private-key")
    } else if run("ghp_", 30, token)
        || run("gho_", 30, token)
        || run("ghs_", 30, token)
        || run("github_pat_", 30, token)
        || run("sk-", 24, token)
        || run("xoxb-", 20, token)
        || run("xoxp-", 20, token)
        || run("AIza", 30, token)
        || run("AKIA", 16, |c| c.is_ascii_uppercase() || c.is_ascii_digit())
    {
        Some("credential-token")
    } else if content.lines().any(|line| {
        let lower = line.to_lowercase();
        lower
            .find("authorization:")
            .map(|at| lower[at + 14..].trim_start())
            .is_some_and(|rest| {
                rest.strip_prefix("bearer ")
                    .is_some_and(|token| token.chars().take_while(|c| token_char(*c)).count() >= 20)
            })
    }) {
        Some("credential-authorization-header")
    } else {
        None
    }
}
fn token_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '=' | '/' | '+')
}

fn exposure(content: &str) -> Vec<Diagnostic> {
    let mut advice = Vec::new();
    let local = ["/Users/", "/home/", "C:\\Users\\"]
        .iter()
        .any(|prefix| content.contains(prefix));
    if local {
        advice.push(diagnostic(
            Level::Advice,
            "Y310",
            "remove machine-local absolute paths; cite repo:/// paths instead",
            None,
        ));
    }
    let private = [
        "://localhost",
        "://127.0.0.1",
        "://10.",
        "://192.168.",
        ".internal/",
        ".local/",
    ]
    .iter()
    .any(|marker| content.contains(marker));
    if private {
        advice.push(diagnostic(
            Level::Advice,
            "Y311",
            "remove private or machine-local URLs from durable memory",
            None,
        ));
    }
    advice
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::resources::memory::{Limits, Options, Scope, Service};
    use chrono::TimeZone;

    fn moment() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 11, 28, 12, 0, 0).unwrap() + chrono::Duration::milliseconds(500)
    }

    fn concept(id: &str, content: &str) -> Concept {
        format::parse(id, content, moment()).unwrap()
    }

    #[tokio::test]
    async fn generic_experience_write_accepts_optional_extensions() {
        let path = std::env::temp_dir().join(format!(
            "ycoding-lifecycle-experience-{}",
            std::process::id()
        ));
        std::fs::create_dir(&path).unwrap();
        let path = std::fs::canonicalize(path).unwrap();
        struct Cleanup(std::path::PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let _cleanup = Cleanup(path.clone());
        let service = Service::new(Options {
            directory: path.clone(),
            home: path.clone(),
            data: path.clone(),
            repository: None,
            limits: Limits::default(),
        })
        .unwrap();
        let content = "---\ntype: Experience\nx-other: {nested: yes}\n---\nA generic concept.\n";
        let written = service
            .write(Scope::Knowledge, "generic", content, None, false)
            .await
            .unwrap();
        assert!(written.created);
        assert!(
            service
                .read(Scope::Knowledge, "generic")
                .unwrap()
                .content
                .contains("x-other: {nested: yes}")
        );
        let transcript = "---\ntype: Experience\n---\nuser: question\nassistant: answer\n";
        assert!(matches!(
            service
                .write(Scope::Knowledge, "transcript", transcript, None, false)
                .await,
            Err(Error::Rejected("experience-transcript"))
        ));
        let too_long = format!("---\ntype: Experience\n---\n{}", "a".repeat(4097));
        assert!(matches!(
            service
                .write(Scope::Knowledge, "too-long", &too_long, None, false)
                .await,
            Err(Error::Rejected("experience-body-too-long"))
        ));
    }

    #[tokio::test]
    async fn malformed_human_verification_cannot_be_added_without_approval() {
        let path =
            std::env::temp_dir().join(format!("ycoding-lifecycle-human-{}", std::process::id()));
        std::fs::create_dir(&path).unwrap();
        let path = std::fs::canonicalize(path).unwrap();
        struct Cleanup(std::path::PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let _cleanup = Cleanup(path.clone());
        let service = Service::new(Options {
            directory: path.clone(),
            home: path.clone(),
            data: path.clone(),
            repository: None,
            limits: Limits::default(),
        })
        .unwrap();
        for (id, verification) in [
            ("missing", "{by: 'human:reviewer'}"),
            ("bad-time", "{by: 'human:reviewer', at: invalid}"),
            ("bad-actor", "{by: 'human: reviewer', at: '2026-01-01'}"),
        ] {
            let content = format!("---\ntype: Note\nverified: [{verification}]\n---\nBody.\n");
            assert!(matches!(
                service
                    .write(Scope::Knowledge, id, &content, None, false)
                    .await,
                Err(Error::Rejected("human-actor-unconfirmed"))
            ));
        }
        let malformed =
            "---\ntype: Note\nverified: [{by: 'human: reviewer', at: '2026-01-01'}]\n---\nBody.\n";
        assert!(matches!(
            service
                .write(Scope::Knowledge, "bad-approved", malformed, None, true)
                .await,
            Err(Error::Rejected("human-actor-malformed"))
        ));
        for (id, verification) in [
            ("approved-missing", "{by: 'human:reviewer'}"),
            ("approved-bad-time", "{by: 'human:reviewer', at: invalid}"),
        ] {
            let content = format!("---\ntype: Note\nverified: [{verification}]\n---\nBody.\n");
            service
                .write(Scope::Knowledge, id, &content, None, true)
                .await
                .unwrap();
            assert_eq!(
                concept(id, &service.read(Scope::Knowledge, id).unwrap().content)
                    .summary
                    .signals
                    .trust,
                okf::Trust::Unverified
            );
        }
        let root = service.status(Scope::Knowledge).unwrap().root;
        std::fs::create_dir_all(&root).unwrap();
        let existing = "---\ntype: Note\nverified: [{by: 'human:reviewer'}]\n---\nBody.\n";
        std::fs::write(root.join("existing.md"), existing).unwrap();
        let digest = format::sha256(existing);
        service
            .write(Scope::Knowledge, "existing", existing, Some(&digest), false)
            .await
            .unwrap();
        assert_eq!(
            concept(
                "existing",
                &service.read(Scope::Knowledge, "existing").unwrap().content
            )
            .summary
            .signals
            .trust,
            okf::Trust::Unverified
        );
        let changed = existing.replace("human:reviewer", "human:another");
        assert!(matches!(
            service
                .write(Scope::Knowledge, "existing", &changed, Some(&digest), false)
                .await,
            Err(Error::Rejected("human-actor-unconfirmed"))
        ));
        let duplicated = existing.replace(
            "[{by: 'human:reviewer'}]",
            "[{by: 'human:reviewer'}, {by: 'human:reviewer'}]",
        );
        assert!(matches!(
            service
                .write(
                    Scope::Knowledge,
                    "existing",
                    &duplicated,
                    Some(&digest),
                    false
                )
                .await,
            Err(Error::Rejected("human-actor-unconfirmed"))
        ));
        assert_eq!(
            std::fs::read_to_string(root.join("existing.md")).unwrap(),
            existing
        );
        std::fs::write(root.join("existing-bad.md"), malformed).unwrap();
        let digest = format::sha256(malformed);
        service
            .write(
                Scope::Knowledge,
                "existing-bad",
                malformed,
                Some(&digest),
                false,
            )
            .await
            .unwrap();
        assert_eq!(
            concept(
                "existing-bad",
                &service
                    .read(Scope::Knowledge, "existing-bad")
                    .unwrap()
                    .content
            )
            .summary
            .signals
            .trust,
            okf::Trust::Unverified
        );
        let valid = "---\ntype: Note\ngenerated: {by: tool/1, at: '2026-01-01'}\nverified: [{by: 'human:reviewer', at: '2026-01-02'}]\n---\nBody.\n";
        std::fs::write(root.join("existing-valid.md"), valid).unwrap();
        let duplicated = valid.replace(
            "[{by: 'human:reviewer', at: '2026-01-02'}]",
            "[{by: 'human:reviewer', at: '2026-01-02'}, {by: 'human:reviewer', at: '2026-01-02'}]",
        );
        assert!(matches!(
            service
                .write(
                    Scope::Knowledge,
                    "existing-valid",
                    &duplicated,
                    Some(&format::sha256(valid)),
                    false,
                )
                .await,
            Err(Error::Rejected("human-actor-unconfirmed"))
        ));
        assert_eq!(
            std::fs::read_to_string(root.join("existing-valid.md")).unwrap(),
            valid
        );
    }

    #[tokio::test]
    async fn replacement_preserves_history_without_reusing_it_for_changed_content() {
        let path =
            std::env::temp_dir().join(format!("ycoding-lifecycle-update-{}", std::process::id()));
        std::fs::create_dir(&path).unwrap();
        let path = std::fs::canonicalize(path).unwrap();
        struct Cleanup(std::path::PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let _cleanup = Cleanup(path.clone());
        let service = Service::with_clock(
            Options {
                directory: path.clone(),
                home: path.clone(),
                data: path.clone(),
                repository: None,
                limits: Limits::default(),
            },
            Box::new(moment),
        )
        .unwrap();
        let root = service.status(Scope::Knowledge).unwrap().root;
        std::fs::create_dir_all(&root).unwrap();
        let original = "---\ntype: Note\ngenerated: {by: tool/1, at: '2026-11-28T11:59:00Z', x-extra: {nested: value}}\nverified: {by: 'human:reviewer', at: '2026-11-28T12:00:00Z'}\n---\nOriginal.\n";
        std::fs::write(root.join("a.md"), original).unwrap();
        let digest = format::sha256(original);
        service
            .write(
                Scope::Knowledge,
                "a",
                "---\ntype: Note\n---\nChanged.\n",
                Some(&digest),
                false,
            )
            .await
            .unwrap();
        let read = service.read(Scope::Knowledge, "a").unwrap();
        let after = concept("a", &read.content);
        assert_eq!(after.summary.signals.trust, okf::Trust::Unverified);
        assert_eq!(
            after.summary.meta.verified,
            concept("a", original).summary.meta.verified
        );
        assert_eq!(
            after.doc.yaml["generated"]["x-extra"]["nested"].as_str(),
            Some("value")
        );
        let future = original.replace("12:00:00Z", "12:01:00Z");
        std::fs::write(root.join("future.md"), &future).unwrap();
        let digest = format::sha256(&future);
        assert!(matches!(
            service
                .write(
                    Scope::Knowledge,
                    "future",
                    "---\ntype: Note\n---\nChanged.\n",
                    Some(&digest),
                    false,
                )
                .await,
            Err(Error::Rejected("verification-not-older-than-edit"))
        ));
        assert_eq!(
            std::fs::read_to_string(root.join("future.md")).unwrap(),
            future
        );
    }

    #[test]
    fn content_change_at_verification_instant_is_rejected() {
        let original = "---\ntype: Note\ngenerated: {by: tool/1, at: '2026-11-28T11:59:00Z'}\nverified: {by: 'human:reviewer', at: '2026-11-28T12:00:00.500Z'}\n---\nOriginal.\n";
        let before = concept("a", original);
        let edited = original.replace("Original.", "Changed.");
        let result = prepare(
            "a",
            &edited,
            &Authoring {
                now: moment(),
                allow_human_actor: false,
                before: Some(&before),
                others: &[],
            },
        );
        assert!(matches!(
            result,
            Err(Error::Rejected("verification-not-older-than-edit"))
        ));
    }

    #[test]
    fn new_generated_extension_survives_without_rewriting_original_stamp() {
        let original = "---\ntype: Note\ngenerated: {by: tool/1, at: '2026-11-28T11:59:00Z'}\n---\nOriginal.\n";
        let before = concept("a", original);
        let edited = original.replace(
            "at: '2026-11-28T11:59:00Z'",
            "at: '2026-11-28T11:59:00Z', x-extra: {nested: value}",
        );
        let result = prepare(
            "a",
            &edited,
            &Authoring {
                now: moment(),
                allow_human_actor: false,
                before: Some(&before),
                others: &[],
            },
        )
        .unwrap();
        let after = concept("a", &result.content);
        assert_eq!(after.summary.meta.generated, before.summary.meta.generated);
        assert_eq!(
            after.doc.yaml["generated"]["x-extra"]["nested"].as_str(),
            Some("value")
        );
    }

    #[test]
    fn changed_identifier_does_not_keep_prior_verification() {
        let original = "---\ntype: Note\ngenerated: {by: tool/1, at: '2026-11-28T11:58:00Z'}\nverified: {by: 'human:reviewer', at: '2026-11-28T11:59:00Z'}\n---\nUse `CaseKey`.\n";
        let before = concept("a", original);
        let edited = original.replace("CaseKey", "casekey");
        let result = prepare(
            "a",
            &edited,
            &Authoring {
                now: moment(),
                allow_human_actor: false,
                before: Some(&before),
                others: &[],
            },
        )
        .unwrap();
        assert_eq!(
            concept("a", &result.content).summary.signals.trust,
            okf::Trust::Unverified
        );
    }
}
