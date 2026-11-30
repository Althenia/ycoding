use super::{
    Error, edit,
    format::{Concept, sha256},
    okf,
};
use yaml_rust2::Yaml;

pub const TYPE: &str = "Experience";
pub const CUE: &str = "x-ycoding-cue";
pub const LESSON: &str = "x-ycoding-lesson";
pub const APPLICABILITY: &str = "x-ycoding-applicability";
pub const OUTCOME: &str = "x-ycoding-outcome";
pub const CONFIDENCE: &str = "x-ycoding-confidence";
pub const HARNESS_CHANGE: &str = "x-ycoding-harness-change";

const CUE_LIMIT: usize = 240;
const LESSON_LIMIT: usize = 600;
const APPLICABILITY_LIMIT: usize = 240;
const REFERENCE_LIMIT: usize = 300;
const EVIDENCE_LIMIT: usize = 8;
const BODY_LIMIT: usize = 4096;
const ROLE_PREFIXES: [&str; 6] = ["user:", "assistant:", "system:", "human:", "tool:", "ai:"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Success,
    Failure,
}
impl Outcome {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Success => "success",
            Self::Failure => "failure",
        }
    }
    fn label(self) -> &'static str {
        match self {
            Self::Success => "Success",
            Self::Failure => "Failure",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Evidence {
    pub resource: String,
    pub title: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Experience {
    pub cue: String,
    pub lesson: String,
    pub applicability: String,
    pub outcome: Outcome,
    pub confidence: f64,
    pub evidence: Vec<Evidence>,
    pub harness_change: Option<String>,
    pub tags: Vec<String>,
}

pub fn is(type_name: &str) -> bool {
    type_name.trim().eq_ignore_ascii_case(TYPE)
}

fn clip(text: &str, limit: usize) -> String {
    text.chars().take(limit).collect()
}

pub fn id(experience: &Experience) -> String {
    let slug = experience
        .cue
        .to_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect::<String>()
        .split('-')
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    let slug = clip(&slug, 40);
    let digest = sha256(&experience.cue);
    let parts = [
        slug.trim_end_matches('-'),
        &digest[..6],
        experience.outcome.as_str(),
    ];
    format!(
        "experiences/{}",
        parts
            .iter()
            .filter(|part| !part.is_empty())
            .copied()
            .collect::<Vec<_>>()
            .join("-")
    )
}

pub fn render(experience: &Experience) -> String {
    let mut tags = vec!["experience".to_owned()];
    for tag in &experience.tags {
        if !tags.contains(tag) {
            tags.push(tag.clone());
        }
    }
    let mut lines = vec![
        "---".to_owned(),
        format!("type: {TYPE}"),
        format!(
            "title: {}",
            edit::quote(&format!(
                "{}: {}",
                experience.outcome.label(),
                clip(&experience.cue, 80)
            ))
        ),
        format!(
            "description: {}",
            edit::quote(&clip(&experience.lesson, 240))
        ),
        format!(
            "tags: [{}]",
            tags.iter()
                .map(|tag| edit::quote(tag))
                .collect::<Vec<_>>()
                .join(", ")
        ),
    ];
    if !experience.evidence.is_empty() {
        lines.push("sources:".into());
        for (index, item) in experience.evidence.iter().enumerate() {
            lines.push(format!("  - id: e{}", index + 1));
            lines.push(format!("    resource: {}", edit::quote(&item.resource)));
            lines.push(format!("    title: {}", edit::quote(&item.title)));
        }
    }
    lines.push("verified: []".into());
    lines.push("x-ycoding-non-expiring: true".into());
    lines.extend([
        format!("{CUE}: {}", edit::quote(&experience.cue)),
        format!("{LESSON}: {}", edit::quote(&experience.lesson)),
        format!(
            "{APPLICABILITY}: {}",
            edit::quote(&experience.applicability)
        ),
        format!("{OUTCOME}: {}", experience.outcome.as_str()),
        format!(
            "{CONFIDENCE}: {}",
            edit::quote(&experience.confidence.to_string())
        ),
    ]);
    if let Some(change) = &experience.harness_change {
        lines.push(format!("{HARNESS_CHANGE}: {}", edit::quote(change)));
    }
    lines.push("---".into());
    let citations = (1..=experience.evidence.len())
        .map(|number| format!("[^e{number}]"))
        .collect::<String>();
    lines.extend([
        String::new(),
        "# Cue".into(),
        String::new(),
        experience.cue.clone(),
        String::new(),
        "# Lesson".into(),
        String::new(),
        format!("{}{citations}", experience.lesson),
        String::new(),
        "# Evidence".into(),
        String::new(),
    ]);
    lines.extend(experience.evidence.iter().enumerate().map(|(index, item)| {
        format!(
            "[^e{}]: {}",
            index + 1,
            if item.title.trim().is_empty() {
                &item.resource
            } else {
                &item.title
            }
        )
    }));
    lines.push(String::new());
    lines.join("\n")
}

fn single_line(yaml: &Yaml, key: &str, limit: usize, reason: &'static str) -> Result<(), Error> {
    match &yaml[key] {
        Yaml::String(text)
            if !text.trim().is_empty()
                && !text.contains(['\n', '\r'])
                && text.chars().count() <= limit =>
        {
            Ok(())
        }
        _ => Err(Error::Rejected(reason)),
    }
}

fn confidence(value: &Yaml) -> Result<(), Error> {
    let parsed = match value {
        Yaml::Real(text) | Yaml::String(text) => text.trim().parse::<f64>().ok(),
        Yaml::Integer(number) => Some(*number as f64),
        _ => None,
    };
    match parsed {
        Some(number) if number.is_finite() && (0.0..=1.0).contains(&number) => Ok(()),
        _ => Err(Error::Rejected("experience-confidence-invalid")),
    }
}

fn reference(text: &str) -> bool {
    !text.is_empty()
        && text.chars().count() <= REFERENCE_LIMIT
        && !text.chars().any(char::is_whitespace)
}

fn evidence_resource(resource: &str) -> bool {
    if !reference(resource) {
        return false;
    }
    match resource.split_once("://") {
        Some((scheme, rest)) => {
            !rest.is_empty()
                && !scheme.eq_ignore_ascii_case("file")
                && scheme.starts_with(|c: char| c.is_ascii_alphabetic())
                && scheme
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-'))
        }
        None => resource.starts_with('/') && resource.ends_with(".md"),
    }
}

fn evidence(yaml: &Yaml) -> Result<(), Error> {
    let sources = okf::items(&yaml["sources"]);
    if sources.is_empty() {
        return Err(Error::Rejected("experience-evidence-missing"));
    }
    if sources.len() > EVIDENCE_LIMIT
        || !sources
            .iter()
            .all(|source| matches!(&source["resource"], Yaml::String(resource) if evidence_resource(resource)))
    {
        return Err(Error::Rejected("experience-evidence-invalid"));
    }
    Ok(())
}

fn transcript(body: &str) -> Result<(), Error> {
    if body.len() > BODY_LIMIT {
        return Err(Error::Rejected("experience-body-too-long"));
    }
    let turns = body
        .lines()
        .map(|line| line.trim_start().to_lowercase())
        .filter(|line| ROLE_PREFIXES.iter().any(|role| line.starts_with(role)))
        .count();
    if turns >= 2 {
        return Err(Error::Rejected("experience-transcript"));
    }
    Ok(())
}

pub fn validate_body(concept: &Concept) -> Result<(), Error> {
    transcript(&concept.body)
}

pub(super) fn diagnostics(concept: &Concept) -> Vec<super::okf::Diagnostic> {
    let yaml = &concept.doc.yaml;
    let checks = [
        (
            CUE,
            single_line(yaml, CUE, CUE_LIMIT, "experience-cue-invalid").is_ok(),
        ),
        (
            LESSON,
            single_line(yaml, LESSON, LESSON_LIMIT, "experience-lesson-invalid").is_ok(),
        ),
        (
            APPLICABILITY,
            single_line(
                yaml,
                APPLICABILITY,
                APPLICABILITY_LIMIT,
                "experience-applicability-invalid",
            )
            .is_ok(),
        ),
        (
            OUTCOME,
            matches!(yaml[OUTCOME].as_str(), Some("success" | "failure")),
        ),
        (CONFIDENCE, confidence(&yaml[CONFIDENCE]).is_ok()),
        (
            HARNESS_CHANGE,
            matches!(&yaml[HARNESS_CHANGE], Yaml::String(text) if reference(text)),
        ),
    ];
    checks
        .into_iter()
        .filter(|(key, valid)| !*valid && !super::okf::blank(&yaml[*key]))
        .map(|(key, _)| {
            super::okf::diagnostic(
                super::okf::Level::Advice,
                "Y306",
                format!("{key} is not a valid Experience field"),
                None,
            )
        })
        .collect()
}

pub fn validate(concept: &Concept) -> Result<(), Error> {
    let yaml = &concept.doc.yaml;
    single_line(yaml, CUE, CUE_LIMIT, "experience-cue-invalid")?;
    single_line(yaml, LESSON, LESSON_LIMIT, "experience-lesson-invalid")?;
    single_line(
        yaml,
        APPLICABILITY,
        APPLICABILITY_LIMIT,
        "experience-applicability-invalid",
    )?;
    if !matches!(yaml[OUTCOME].as_str(), Some("success" | "failure")) {
        return Err(Error::Rejected("experience-outcome-invalid"));
    }
    confidence(&yaml[CONFIDENCE])?;
    match &yaml[HARNESS_CHANGE] {
        Yaml::BadValue | Yaml::Null => {}
        Yaml::String(text) if reference(text) => {}
        _ => return Err(Error::Rejected("experience-harness-change-invalid")),
    }
    evidence(yaml)?;
    transcript(&concept.body)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::resources::memory::format::parse;

    fn input() -> Experience {
        Experience {
            cue: "Build fails".into(),
            lesson: "Inspect the compiler error".into(),
            applicability: "Rust projects".into(),
            outcome: Outcome::Success,
            confidence: 0.5,
            evidence: vec![Evidence {
                resource: "repo:///guide.md".into(),
                title: "Guide".into(),
            }],
            harness_change: None,
            tags: vec![],
        }
    }

    fn concept(content: &str) -> Concept {
        parse("example", content, chrono::Utc::now()).unwrap()
    }

    #[test]
    fn strict_validation_rejects_fabricated_and_missing_evidence() {
        let mut experience = input();
        assert_eq!(validate(&concept(&render(&experience))), Ok(()));
        for resource in [
            "relative/path.md",
            "has space",
            "/no-extension",
            "file:///etc/passwd",
        ] {
            experience.evidence[0].resource = resource.into();
            assert_eq!(
                validate(&concept(&render(&experience))),
                Err(Error::Rejected("experience-evidence-invalid")),
                "{resource}"
            );
        }
        experience.evidence.clear();
        assert_eq!(
            validate(&concept(&render(&experience))),
            Err(Error::Rejected("experience-evidence-missing"))
        );
    }

    #[test]
    fn strict_validation_rejects_empty_evidence_even_with_a_valid_source() {
        let mut experience = input();
        experience.evidence.push(Evidence {
            resource: String::new(),
            title: String::new(),
        });
        assert_eq!(
            validate(&concept(&render(&experience))),
            Err(Error::Rejected("experience-evidence-invalid"))
        );
    }

    #[test]
    fn strict_validation_rejects_a_source_without_a_resource_next_to_a_valid_one() {
        let content = render(&input()).replacen(
            "\n  - id: e1\n",
            "\n  - id: e0\n    title: \"No resource\"\n  - id: e1\n",
            1,
        );
        assert!(content.contains("e0"), "{content}");
        assert_eq!(
            validate(&concept(&content)),
            Err(Error::Rejected("experience-evidence-invalid"))
        );
    }

    #[test]
    fn strict_validation_rejects_blank_resource_in_mixed_evidence() {
        let mut experience = input();
        experience.evidence.push(Evidence {
            resource: "   ".into(),
            title: "Missing resource".into(),
        });
        assert_eq!(
            validate(&concept(&render(&experience))),
            Err(Error::Rejected("experience-evidence-invalid"))
        );
    }

    #[test]
    fn strict_validation_preserves_field_and_evidence_limits() {
        let mut experience = input();
        experience.cue = "a".repeat(CUE_LIMIT);
        experience.lesson = "b".repeat(LESSON_LIMIT);
        experience.applicability = "c".repeat(APPLICABILITY_LIMIT);
        experience.confidence = 1.0;
        experience.evidence = vec![experience.evidence[0].clone(); EVIDENCE_LIMIT];
        assert_eq!(validate(&concept(&render(&experience))), Ok(()));

        for (key, value, reason) in [
            (CUE, "a".repeat(CUE_LIMIT + 1), "experience-cue-invalid"),
            (
                LESSON,
                "a".repeat(LESSON_LIMIT + 1),
                "experience-lesson-invalid",
            ),
            (
                APPLICABILITY,
                "a".repeat(APPLICABILITY_LIMIT + 1),
                "experience-applicability-invalid",
            ),
            (OUTCOME, "unknown".into(), "experience-outcome-invalid"),
            (CONFIDENCE, "1.1".into(), "experience-confidence-invalid"),
            (
                HARNESS_CHANGE,
                "has whitespace".into(),
                "experience-harness-change-invalid",
            ),
        ] {
            let mut candidate = concept(&render(&experience));
            let Yaml::Hash(fields) = &mut candidate.doc.yaml else {
                panic!("mapping")
            };
            fields.insert(Yaml::String(key.into()), Yaml::String(value));
            assert_eq!(validate(&candidate), Err(Error::Rejected(reason)), "{key}");
        }
        experience.evidence.push(experience.evidence[0].clone());
        assert_eq!(
            validate(&concept(&render(&experience))),
            Err(Error::Rejected("experience-evidence-invalid"))
        );
        experience.evidence = vec![Evidence {
            resource: "file:///private.md".into(),
            title: String::new(),
        }];
        assert_eq!(
            validate(&concept(&render(&experience))),
            Err(Error::Rejected("experience-evidence-invalid"))
        );
    }

    #[test]
    fn body_safety_checks_bytes_and_speaker_turns() {
        assert_eq!(transcript(&"a".repeat(BODY_LIMIT)), Ok(()));
        assert_eq!(
            transcript(&format!("{}é", "a".repeat(BODY_LIMIT - 1))),
            Err(Error::Rejected("experience-body-too-long"))
        );
        assert_eq!(transcript("  USER: one line\nplain text"), Ok(()));
        assert_eq!(
            transcript("  USER: first\n  Assistant: second"),
            Err(Error::Rejected("experience-transcript"))
        );
    }

    #[test]
    fn generic_body_validation_allows_missing_and_malformed_metadata() {
        let minimal = concept("---\ntype: Experience\n---\nA lesson.\n");
        assert_eq!(validate_body(&minimal), Ok(()));
        let empty = concept(
            "---\ntype: Experience\nx-ycoding-cue: ''\nx-ycoding-confidence: null\n---\nA lesson.\n",
        );
        assert_eq!(validate_body(&empty), Ok(()));
        let content = "---\ntype: Experience\nx-ycoding-cue: [unexpected]\nx-ycoding-confidence: 2\n---\nA lesson.\n";
        let mut candidate = concept(content);
        assert_eq!(validate_body(&candidate), Ok(()));
        candidate.body = "x".repeat(BODY_LIMIT);
        assert_eq!(validate_body(&candidate), Ok(()));
        candidate.body = "USER: one\nassistant: two".into();
        assert_eq!(
            validate_body(&candidate),
            Err(Error::Rejected("experience-transcript"))
        );
        candidate.body = "x".repeat(BODY_LIMIT + 1);
        assert_eq!(
            validate_body(&candidate),
            Err(Error::Rejected("experience-body-too-long"))
        );
    }

    #[test]
    fn optional_field_diagnostics_report_only_invalid_present_values() {
        let minimal = concept("---\ntype: Experience\n---\nA lesson.\n");
        assert!(diagnostics(&minimal).is_empty());
        for value in [Yaml::Null, Yaml::String(String::new()), Yaml::Array(vec![])] {
            let mut candidate = minimal.clone();
            let Yaml::Hash(fields) = &mut candidate.doc.yaml else {
                panic!("mapping")
            };
            for key in [
                CUE,
                LESSON,
                APPLICABILITY,
                OUTCOME,
                CONFIDENCE,
                HARNESS_CHANGE,
            ] {
                fields.insert(Yaml::String(key.into()), value.clone());
            }
            assert!(diagnostics(&candidate).is_empty());
        }
        for (key, value) in [
            (CUE, Yaml::String("x".repeat(CUE_LIMIT + 1))),
            (LESSON, Yaml::String("two\nlines".into())),
            (APPLICABILITY, Yaml::Boolean(true)),
            (OUTCOME, Yaml::String("unexpected-value".into())),
            (CONFIDENCE, Yaml::String("1.1".into())),
            (HARNESS_CHANGE, Yaml::String("has whitespace".into())),
        ] {
            let mut candidate = minimal.clone();
            let Yaml::Hash(fields) = &mut candidate.doc.yaml else {
                panic!("mapping")
            };
            fields.insert(Yaml::String(key.into()), value);
            let found = diagnostics(&candidate);
            assert_eq!(found.len(), 1, "{key}");
            assert_eq!(found[0].level, super::super::okf::Level::Advice);
            assert_eq!(found[0].code, "Y306");
            assert!(found[0].message.contains(key));
            assert!(!found[0].message.contains("unexpected-value"));
            assert!(!found[0].message.contains("has whitespace"));
            assert_eq!(validate_body(&candidate), Ok(()));
        }
        let mut candidate = minimal.clone();
        let Yaml::Hash(fields) = &mut candidate.doc.yaml else {
            panic!("mapping")
        };
        for key in [
            CUE,
            LESSON,
            APPLICABILITY,
            OUTCOME,
            CONFIDENCE,
            HARNESS_CHANGE,
        ] {
            fields.insert(Yaml::String(key.into()), Yaml::Boolean(true));
        }
        let found = diagnostics(&candidate);
        assert_eq!(found.len(), 6);
        assert!(found.iter().all(|item| !item.message.contains("true")));
        assert_eq!(validate_body(&candidate), Ok(()));
        assert!(diagnostics(&concept(&render(&input()))).is_empty());
    }

    #[test]
    fn strict_validation_rejects_missing_and_malformed_producer_fields() {
        let required = [
            (CUE, "experience-cue-invalid"),
            (LESSON, "experience-lesson-invalid"),
            (APPLICABILITY, "experience-applicability-invalid"),
            (OUTCOME, "experience-outcome-invalid"),
            (CONFIDENCE, "experience-confidence-invalid"),
        ];
        for (key, reason) in required {
            for value in [
                Yaml::BadValue,
                Yaml::Null,
                Yaml::String(String::new()),
                Yaml::Array(vec![]),
            ] {
                let mut candidate = concept(&render(&input()));
                let Yaml::Hash(fields) = &mut candidate.doc.yaml else {
                    panic!("mapping")
                };
                if matches!(value, Yaml::BadValue) {
                    fields.remove(&Yaml::String(key.into()));
                } else {
                    fields.insert(Yaml::String(key.into()), value);
                }
                assert_eq!(validate(&candidate), Err(Error::Rejected(reason)), "{key}");
            }
        }
        for value in ["NaN", "-0.1", "inf"] {
            let mut candidate = concept(&render(&input()));
            let Yaml::Hash(fields) = &mut candidate.doc.yaml else {
                panic!("mapping")
            };
            fields.insert(Yaml::String(CONFIDENCE.into()), Yaml::String(value.into()));
            assert_eq!(
                validate(&candidate),
                Err(Error::Rejected("experience-confidence-invalid")),
                "{value}"
            );
        }
    }
}
