use std::{collections::BTreeMap, path::Path};
use ycoding_core::resources::{
    agent::{self, Service, prompts},
    config::{Entry, Roots},
    discovery::markdown,
};
use ycoding_schema::{DomainEncode, JsonValue, parse_json, permission};

fn helper_prompt(id: &str) -> &'static str {
    match id {
        "btw" => prompts::BTW,
        "compaction" => prompts::COMPACTION,
        "title" => prompts::TITLE,
        "goal" => prompts::GOAL,
        "prediction" => prompts::PREDICTION,
        "prompt" => prompts::PROMPT,
        "summary" => prompts::SUMMARY,
        _ => panic!("unknown helper prompt {id}"),
    }
}

fn hash(value: &str) -> String {
    ring::digest::digest(&ring::digest::SHA256, value.as_bytes())
        .as_ref()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn roots() -> Roots {
    let roots = Roots::runtime(
        Path::new("/home/fixture"),
        Path::new("/tmp"),
        &BTreeMap::from([(
            "YCODING_CONFIG_DIR".into(),
            std::env::temp_dir()
                .join(format!("ycoding-builtin-agents-{}", std::process::id()))
                .to_str()
                .unwrap()
                .into(),
        )]),
    )
    .unwrap();
    roots.seed_user_prompts().unwrap();
    roots
}

#[test]
fn all_builtin_fields_and_full_prompts_match_contract_fixtures() {
    let service = Service::new(
        agent::builtin::catalog(&roots(), ycoding_schema::session_scope::Scope::Bound).unwrap(),
    );
    let project = prompts::PROJECT;
    let main = prompts::MAIN;
    let notice = prompts::NOTICE;
    let child = prompts::CHILD;
    let fixtures = [
        (
            "GSD",
            "GSD",
            "primary",
            0.6,
            "#e67e22",
            include_str!("../src/resources/agent/agents/GSD.md"),
            "78cc0e014af83fab911387220452b9061e44e56bef4092484c1436301d708866",
        ),
        (
            "architech",
            "Architech",
            "primary",
            0.5,
            "#3498db",
            include_str!("../src/resources/agent/agents/architech.md"),
            "8fab45e1c7c97caf599a046af6a51e93762857a177bf030bdf39c7290ee15c92",
        ),
        (
            "god",
            "God",
            "primary",
            0.6,
            "#f1c40f",
            include_str!("../src/resources/agent/agents/god.md"),
            "3c999cda889218c07a254272acad9d496715531f1f597d50af66f22b75d1ba4d",
        ),
        (
            "yangi",
            "Yangi",
            "primary",
            0.5,
            "#2ecc71",
            include_str!("../src/resources/agent/agents/yangi.md"),
            "79e56ebc88b6f08b40214a32d767ab0a0ff803aca3a886073e94d5fc7c6e22f0",
        ),
        (
            "occam",
            "Occam",
            "subagent",
            0.4,
            "#2ecc71",
            include_str!("../src/resources/agent/agents/occam.md"),
            "9aefeca98c4447cf91b26a54e05aaaf6c8a8b4a0de9e8b3bd1004afdcc0ec407",
        ),
        (
            "omoikane",
            "Omoikane",
            "subagent",
            0.5,
            "#3498db",
            include_str!("../src/resources/agent/agents/omoikane.md"),
            "851320d3d53a4d27ed3d2d607e11888a481001f40145c4ae912fc79c6f7b6850",
        ),
        (
            "wittgenstein",
            "Wittgenstein",
            "subagent",
            0.4,
            "#95a5a6",
            include_str!("../src/resources/agent/agents/wittgenstein.md"),
            "535bd19f144c269e7b2027eeebfdd50aff8fb7fdc38258515faae09db4b9654e",
        ),
        (
            "zeus",
            "Zeus",
            "subagent",
            0.6,
            "#f1c40f",
            include_str!("../src/resources/agent/agents/zeus.md"),
            "79a11779899559817f41a004df074cbfab88025d30edb057022d6b6bdceeb612",
        ),
    ];
    for (id, name, mode, temperature, color, source, digest) in fixtures {
        let expected = markdown::parse(source).unwrap();
        let system = if mode == "primary" {
            [project, expected.content.trim(), notice, main].join("\n\n")
        } else {
            [project, expected.content.trim(), child].join("\n\n")
        };
        assert_eq!(
            hash(&system),
            digest,
            "approved full prompt changed for {id}"
        );
        let actual = service.get(&id.into()).unwrap();
        assert_eq!(
            actual.system.as_ref().unwrap().to_utf8().unwrap(),
            system,
            "full prompt bytes for {id}"
        );
        assert_eq!(actual.name, name.into());
        assert_eq!(
            service
                .list()
                .iter()
                .find(|agent| agent.id == id.into())
                .unwrap()
                .name,
            name.into()
        );
        let JsonValue::Object(encoded) = actual.encode() else {
            panic!("agent projection must be an object")
        };
        assert_eq!(
            encoded.get(&"name".into()),
            Some(&JsonValue::String(name.into()))
        );
        assert_eq!(
            actual.description.as_ref().unwrap().encode(),
            expected.data.get("description").unwrap().json().unwrap()
        );
        assert_eq!(actual.mode, mode.into());
        assert_eq!(
            actual.request.body.0.get(&"temperature".into()),
            Some(&JsonValue::Number(temperature))
        );
        assert_eq!(actual.color.as_ref().unwrap().0, color.into());
        assert!(
            actual.model.is_none()
                && actual.steps.is_none()
                && actual.locations.is_none()
                && !actual.hidden
        );
        assert!(actual.request.settings.0.is_empty() && actual.request.headers.is_empty());
    }
    for (id, name, digest) in [
        (
            "btw",
            "BTW",
            "83423bcec2899bb44a8fa1af74119da5d197d45d06fbc2654eb5b7d750a2d25c",
        ),
        (
            "compaction",
            "Compaction",
            "401e093eb8e05379e647426d763069ed777a8db1b79ae7ca4ed9d32a05ba6510",
        ),
        (
            "title",
            "Title",
            "37862fa0f0b9474eac0b15c3798a5f59168243b0840ee4142fb40f01abb606f1",
        ),
        (
            "goal",
            "Goal",
            "7921cd84982f04968f812e51e1a78fc1207d3938832ca2add662ab879d70def8",
        ),
        (
            "prediction",
            "Prediction",
            "0f45ba73ac18544692dc4968ffd92714db9614c817e5b0e1b074c601deb732ed",
        ),
        (
            "prompt",
            "Prompt",
            "2acc4ae3b11c5c3c4e187298bdc9559c7a23111e4523c71f80925d997051c173",
        ),
        (
            "decision",
            "Decision",
            "32d8388d0faf589c7965fa8204964774d3331095e0b26246b70fadbd658d1884",
        ),
        (
            "yolo-permission",
            "Yolo Permission",
            "8d0a0a24f6508fed196698b996e44edbd626b71934c577e9d81ad9f327ae8bc3",
        ),
        (
            "yolo-guardrail",
            "Yolo Guardrail",
            "a77bd7cda1297c9ac258c32027edc5c01afca531bd7c021121ae7987d59db2ce",
        ),
        (
            "yolo-answer",
            "Yolo Answer",
            "1a513b1224b3a73080a622ab78b5518172e04fb5508587cc16c868f8a42cc423",
        ),
        (
            "summary",
            "Summary",
            "786d84f3a8f0c3c65b1ca56c407e0a4bf28694506c2a8ab8ce7a2d24dc870283",
        ),
    ] {
        let expected = match id {
            "decision" => Some(include_str!("fixtures/decision-json-prompt.md")),
            "yolo-permission" => Some(include_str!("fixtures/yolo-permission-json-prompt.md")),
            "yolo-guardrail" => Some(include_str!("fixtures/yolo-guardrail-json-prompt.md")),
            "yolo-answer" => Some(include_str!("fixtures/yolo-answer-json-prompt.md")),
            _ => None,
        }
        .map(|fixture| fixture.trim_end().to_owned())
        .unwrap_or_else(|| helper_prompt(id).to_owned());
        assert_eq!(hash(&expected), digest);
        let actual = service.get(&id.into()).unwrap();
        assert_eq!(actual.system, Some(expected.into()));
        assert_eq!(actual.name, name.into());
        assert_eq!(actual.hidden, id != "btw");
        assert_eq!(
            actual.mode,
            if id == "btw" { "subagent" } else { "primary" }.into()
        );
        assert!(
            actual.description.is_none()
                && actual.color.is_none()
                && actual.request.body.0.is_empty()
        );
    }
    assert_eq!(
        service
            .list()
            .iter()
            .map(|agent| agent.id.as_str().unwrap())
            .collect::<Vec<_>>(),
        [
            "god",
            "GSD",
            "architech",
            "yangi",
            "occam",
            "omoikane",
            "wittgenstein",
            "zeus",
            "btw",
            "compaction",
            "title",
            "goal",
            "prediction",
            "prompt",
            "decision",
            "yolo-permission",
            "yolo-guardrail",
            "yolo-answer",
            "summary"
        ]
    );
}

#[test]
fn builtin_permission_rules_match_ts_tool_policy_in_order() {
    let service = Service::new(
        agent::builtin::catalog(&roots(), ycoding_schema::session_scope::Scope::Bound).unwrap(),
    );
    let defaults = [
        ("*", "*", "allow"),
        ("chatgpt_*", "*", "ask"),
        ("claude_*", "*", "ask"),
        ("browser_script", "*", "ask"),
        ("external_directory", "*", "ask"),
        (
            "external_directory",
            "/home/fixture/.local/share/ycoding/*",
            "allow",
        ),
        ("external_directory", "/tmp/ycoding/*", "allow"),
        ("question", "*", "deny"),
        ("plan_enter", "*", "deny"),
        ("plan_exit", "*", "deny"),
        ("read", "*", "allow"),
        ("read", "*.env", "ask"),
        ("read", "*.env.*", "ask"),
        ("read", "*.env.example", "allow"),
    ]
    .map(|(action, resource, effect)| permission::Rule {
        action: action.into(),
        resource: resource.into(),
        effect: permission::Effect(effect.into()),
    });
    for actual in service.list() {
        let mut expected = Vec::new();
        if actual.hidden || actual.id == "btw".into() {
            expected.extend([("*", "allow"), ("external_directory", "ask")].map(
                |(action, effect)| permission::Rule {
                    action: action.into(),
                    resource: "*".into(),
                    effect: permission::Effect(effect.into()),
                },
            ));
        }
        expected.extend(defaults.iter().cloned());
        if actual.hidden {
            expected.push(permission::Rule {
                action: "*".into(),
                resource: "*".into(),
                effect: permission::Effect("deny".into()),
            });
        }
        if !actual.hidden && actual.id != "btw".into() {
            expected.extend(
                if actual.mode == "primary".into() {
                    vec![
                        ("question", "allow"),
                        ("plan_enter", "allow"),
                        ("shell", "allow"),
                    ]
                } else {
                    vec![("subagent", "deny"), ("shell", "allow")]
                }
                .into_iter()
                .map(|(action, effect)| permission::Rule {
                    action: action.into(),
                    resource: "*".into(),
                    effect: permission::Effect(effect.into()),
                }),
            );
        }
        if actual.id == "btw".into() {
            expected.extend(
                [
                    ("read", "allow"),
                    ("grep", "allow"),
                    ("glob", "allow"),
                    ("webfetch", "allow"),
                    ("websearch", "allow"),
                    ("question", "allow"),
                    ("edit", "ask"),
                    ("write", "ask"),
                    ("patch", "ask"),
                    ("shell", "ask"),
                    ("worktree", "ask"),
                    ("subagent", "deny"),
                ]
                .map(|(action, effect)| permission::Rule {
                    action: action.into(),
                    resource: "*".into(),
                    effect: permission::Effect(effect.into()),
                }),
            );
            expected.extend(defaults[4..7].iter().cloned());
        }
        assert_eq!(
            actual.permissions,
            expected,
            "{}",
            actual.id.as_str().unwrap()
        );
    }
}

#[test]
fn user_then_project_overrides_preserve_builtin_identity_and_unspecified_values() {
    let entries = [
        Entry::Document { path: Some("/home/fixture/.config/ycoding/ycoding.json".into()), info: parse_json(r#"{"permissions":[{"action":"read","resource":"~/private/**","effect":"deny"}],"agents":{"god":{"model":{"providerID":"openai","model":"code","profile":"Work","variant":"high"},"request":{"headers":{"X-Fixture":"user"},"body":{"nested":{"user":true},"user":true}},"steps":7},"team":{"mode":"subagent","system":"user"}}}"#).unwrap() },
        Entry::Document { path: Some("/repo/ycoding.json".into()), info: parse_json(r#"{"default_agent":"yangi","permissions":[{"action":"edit","resource":"$HOME/cache","effect":"ask"}],"agents":{"god":{"description":"project","request":{"body":{"nested":{"project":true},"project":true}},"permissions":[{"action":"read","resource":"$HOME/private/**","effect":"allow"}]},"occam":{"disabled":true},"team":{"system":"project","hidden":true}}}"#).unwrap() },
    ];
    let service = Service::from_documents(
        &entries,
        &roots().home,
        agent::builtin::catalog(&roots(), ycoding_schema::session_scope::Scope::Bound).unwrap(),
    )
    .unwrap();
    let god = service.get(&"god".into()).unwrap();
    assert_eq!(god.name, "God".into());
    assert_eq!(
        god.request.body.0.get(&"temperature".into()),
        Some(&JsonValue::Number(0.6))
    );
    assert_eq!(
        god.request.body.0.get(&"nested".into()),
        Some(&parse_json(r#"{"project":true}"#).unwrap())
    );
    assert!(
        god.request.body.0.get(&"user".into()).is_some()
            && god.request.body.0.get(&"project".into()).is_some()
    );
    assert_eq!(
        god.request.headers.get(&"X-Fixture".into()),
        Some(&JsonValue::String("user".into()))
    );
    assert_eq!(
        god.model.as_ref().unwrap().profile,
        Some(ycoding_schema::model::ProfileName("Work".into()))
    );
    assert_eq!(god.model.as_ref().unwrap().variant, Some("high".into()));
    assert_eq!(god.steps.unwrap().get(), 7);
    assert_eq!(god.locations.as_ref().unwrap().len(), 2);
    assert_eq!(service.list()[0].id, "yangi".into());
    assert!(service.get(&"occam".into()).is_none());
    assert_eq!(
        service.get(&"team".into()).unwrap().system,
        Some(format!("{}\n\nproject", prompts::PROJECT).into())
    );
    assert_eq!(
        god.permissions[17..]
            .iter()
            .map(|rule| (&rule.action, &rule.resource, &rule.effect.0))
            .collect::<Vec<_>>(),
        vec![
            (
                &"read".into(),
                &"/home/fixture/private/**".into(),
                &"deny".into()
            ),
            (&"edit".into(), &"/home/fixture/cache".into(), &"ask".into()),
            (
                &"read".into(),
                &"/home/fixture/private/**".into(),
                &"allow".into()
            )
        ]
    );
}

#[test]
fn standalone_catalog_keeps_identity_and_permissions_without_host_prompts() {
    use ycoding_schema::session_scope::Scope;
    let bound = agent::builtin::catalog(&roots(), Scope::Bound).unwrap();
    let standalone = agent::builtin::catalog(&roots(), Scope::Standalone).unwrap();
    assert_eq!(standalone.len(), bound.len());
    for (actual, original) in standalone.iter().zip(&bound) {
        assert_eq!(actual.id, original.id);
        assert_eq!(actual.name, original.name);
        assert_eq!(actual.description, original.description);
        assert_eq!(actual.mode, original.mode);
        assert_eq!(actual.permissions, original.permissions);
        if actual.hidden || actual.id == "btw".into() {
            assert_eq!(actual.system, original.system);
        }
    }
    for (id, first) in [
        (
            "GSD",
            "You are GSD (Get shit done), a relentless, speed-focused orchestrator built to ship complete verified deliverables, not process.",
        ),
        (
            "architech",
            "You are Architech, a pragmatic systems architect who sets the architectural direction and drives fast, reliable delivery.",
        ),
        (
            "god",
            "You are God, an intuitive, decisive production-software orchestrator.",
        ),
        (
            "yangi",
            "You are Yangi, a master engineer who directs fast, exact, no-nonsense execution.",
        ),
        (
            "occam",
            "You are Occam, a pragmatic minimalist executing one bounded task fast and cleanly.",
        ),
        (
            "omoikane",
            "You are Omoikane, a systems-minded designer and implementer for one bounded task.",
        ),
        (
            "wittgenstein",
            "You are Wittgenstein, a silent, fast executor for one bounded task.",
        ),
        (
            "zeus",
            "You are Zeus, an intuitive, output-driven implementer who owns one bounded task from evidence to verified completion.",
        ),
    ] {
        let actual = standalone
            .iter()
            .find(|agent| agent.id == id.into())
            .unwrap();
        assert_eq!(
            actual.system,
            Some(format!("{first}\n\n{}", prompts::STANDALONE).into())
        );
    }
}

#[test]
fn execution_agents_advance_ready_work_and_recover_owned_workers() {
    let service = Service::new(
        agent::builtin::catalog(&roots(), ycoding_schema::session_scope::Scope::Bound).unwrap(),
    );
    for id in [
        "GSD",
        "architech",
        "god",
        "yangi",
        "occam",
        "omoikane",
        "wittgenstein",
        "zeus",
    ] {
        let system = service
            .get(&id.into())
            .unwrap()
            .system
            .as_ref()
            .unwrap()
            .to_utf8()
            .unwrap();
        for rule in [
            "act on completion and failure events immediately",
            "recover stalled or failed owned workers via native controls",
            "relay verified results",
            "start the next ready step without text-only progress turns",
        ] {
            assert!(system.contains(rule), "{id}: {rule}");
        }
    }
}

#[test]
fn main_session_prompt_preserves_per_category_autonomy_guards() {
    let main = agent::prompts::MAIN;
    let section = main.split_once("\nAutonomy:\n").unwrap().1;
    for statement in [
        "- Permissions, guardrails, and answers each hold an independent mode: `Manual` (default), `Auto`, or `YOLO`.",
        "- `Manual`: requires an explicit decision at ask time with no helper assessment or match verification",
        "- `Auto`: deterministic rules only, no model fallback.",
        "inherits `YOLO` over `Auto` over `Manual` across managed-task ancestry",
        "Guardrails follow the root family's mode",
        "Answers `Auto` is Session-local",
        "- `YOLO`: clears every blocker in its enabled category.",
        "hard, catastrophic, and destructive guardrails",
        "permission denies, ceilings, and explicit-decision requests",
        "all choices, free-text questions, open questions, explicit-decision forms, and child questions",
        "deterministic valid fallback",
        "Project coordinator separation",
        "explicit risk acceptance",
        "New prompts do not turn it off",
        "Neither goals nor `/defer` grant permission or review authority.",
        "never retry deferred actions",
        "normal choices and attribution",
    ] {
        assert!(section.contains(statement), "{statement}");
    }
    for removed in [
        "Four independent Session toggles",
        "autoPermission",
        "autoGuardrail",
        "autoAnswer",
        "auto_answer",
        "/yolo",
        "3 currently behaves like 2",
        "Answers YOLO consults yolo-answer",
        "Neither category calls an evaluator",
        "ancestor Auto never propagates to answers",
    ] {
        assert!(!main.contains(removed), "{removed}");
    }
}

#[test]
fn assembled_agents_use_notifications_and_await_execute_results() {
    let service = Service::new(
        agent::builtin::catalog(&roots(), ycoding_schema::session_scope::Scope::Bound).unwrap(),
    );
    for id in [
        "GSD",
        "architech",
        "god",
        "yangi",
        "occam",
        "omoikane",
        "wittgenstein",
        "zeus",
    ] {
        let agent = service.get(&id.into()).unwrap();
        let system = agent.system.as_ref().unwrap().to_utf8().unwrap();
        for rule in [
            "When only background work remains, yield for its notification—never poll, sleep, or call `ycoding api session.wait`.",
            "Await search and tool promises before indexing or applying array methods.",
        ] {
            assert!(system.contains(rule), "{id}: {rule}");
        }
        if agent.mode == "primary".into() {
            assert!(
                system.contains(
                    "When notifications are unavailable, use bounded low-frequency checks only to supervise active work and catch stalls early."
                ),
                "{id}"
            );
        }
    }
}

#[test]
fn primary_and_child_agents_resolve_recoverable_obstacles_within_their_authority() {
    let service = Service::new(
        agent::builtin::catalog(&roots(), ycoding_schema::session_scope::Scope::Bound).unwrap(),
    );
    for id in [
        "GSD",
        "architech",
        "god",
        "yangi",
        "occam",
        "omoikane",
        "wittgenstein",
        "zeus",
    ] {
        let agent = service.get(&id.into()).unwrap();
        let system = agent.system.as_ref().unwrap().to_utf8().unwrap();
        let shared = &system[..system.find("You are ").unwrap()];
        for rule in [
            "Deliver in the fastest clean path: act on completion and failure events immediately",
            "Verify every change and claim against live evidence before reporting.",
            "Decide reversible implementation, tooling, and debugging choices locally; diagnose root causes and fix failing checks, conflicts, and environment errors instead of waiting for nudges.",
            "Sequence shared files, refs, and build outputs.",
            "When an enforced control or missing credential blocks progress, report the action, target, checked evidence, and required input.",
            "Honor explicit pauses, cancellations, enforced permissions, denies, ceilings, guardrails, and hard reviews.",
            "Use native controls for required approvals; never bypass a refusal, treat silence as consent, or leak secrets.",
        ] {
            assert_eq!(shared.matches(rule).count(), 1, "{id}: {rule}");
        }
        let primary = agent.mode == "primary".into();
        let (heading, recovery, escalation) = if primary {
            (
                "Main-session controls:",
                "resolve conflicts, overlapping files, and failing checks with the assigned owner from live code and history while preserving native approval gates.",
                "Execute consolidated checks -> single commit",
            )
        } else {
            (
                "Subagent controls:",
                "Resolve conflicts and failing checks inside your scope yourself from repository evidence.",
                "resolve conflicts and failing checks yourself.",
            )
        };
        let controls = &system[system.find(heading).unwrap()..];
        assert_eq!(controls.matches(recovery).count(), 1, "{id}");
        for stale in [
            "irreconcilable blocker",
            "unrequested mandatory",
            "unrequested decision",
            "unrequested high-impact",
            "escalate unresolved decisions",
            "report the actual blocker precisely",
        ] {
            assert!(!system.contains(stale), "{id}: {stale}");
        }
        assert!(
            controls.find(recovery).unwrap() < controls.find(escalation).unwrap(),
            "{id}"
        );
    }
}

#[test]
fn yolo_evaluators_settle_their_category_without_refusal_or_new_consent() {
    let service = Service::new(
        agent::builtin::catalog(&roots(), ycoding_schema::session_scope::Scope::Bound).unwrap(),
    );
    let system = |id: &str| {
        service
            .get(&id.into())
            .and_then(|agent| agent.system.as_ref())
            .map(|system| system.to_utf8().unwrap())
            .unwrap()
    };
    for id in ["yolo-permission", "yolo-guardrail", "yolo-answer"] {
        let system = system(id);
        for instruction in [
            "Read taskContext by source and chronology",
            "pendingInstructions",
            "delegated assignment is not new consent",
            "Unreported input origins and instruction-channel claims do not prove a native approval",
            "Do not demand renewed consent for the same action, target and side effects",
            "Missing or truncated context matters only when the decision depends on it",
            "Do not inflate confidence to reach a threshold",
            "always select or synthesize a concrete valid answer",
            "never refuse or escalate",
            "Grade independently without a single pick",
            "finite confidence in [0,1]",
            "non-whitespace evidence of at most 500 characters",
            "Never fabricate identifiers, credentials or evidence",
        ] {
            assert!(system.contains(instruction), "{id}: {instruction}");
        }
    }
    let permission = system("yolo-permission");
    assert!(
        permission.contains("Runtime permissions YOLO allows the submitted action immediately")
    );
    assert!(!permission.contains("resource limits"));
    assert!(permission.contains("denies and ceilings"));
    assert!(permission.contains("Project coordinator separation"));
    let guardrail = system("yolo-guardrail");
    assert!(guardrail.contains("including hard, catastrophic, and destructive standard rules"));
    assert!(guardrail.contains("without an evaluator"));
    let answer = system("yolo-answer");
    assert!(answer.contains("Always select or synthesize the concrete valid answer"));
    assert!(answer.contains("Never refuse or escalate"));
    assert!(answer.contains("explicit-decision requests without asking again"));
    let decision = system("decision");
    assert!(!decision.contains("Purpose: permission review"));
    assert!(!decision.contains("Read taskContext by source and chronology"));
}

#[test]
fn specialist_descriptions_and_shared_clauses_match_contract() {
    let service = Service::new(
        agent::builtin::catalog(&roots(), ycoding_schema::session_scope::Scope::Bound).unwrap(),
    );
    for (id, description) in [
        (
            "GSD",
            "Get shit done: relentless output-oriented orchestrator that drives assigned tasks through every obstacle to a verified deliverable.",
        ),
        (
            "architech",
            "Big-picture systems architect that sees the whole system and its direction, identifies what is lacking, what to remove, and what to add, and orchestrates delivery to completion.",
        ),
        (
            "god",
            "Intuitive, sovereign, evidence-led orchestrator that infers intent from context and evidence without asking, corrects false premises, and directs exceptional delivery.",
        ),
        (
            "occam",
            "Pragmatic minimalist that executes its assigned task directly with the smallest complete change, zero waste, and no unnecessary questions.",
        ),
        (
            "omoikane",
            "Big-picture systems designer and implementer that sees how one bounded task fits the wider direction, what is lacking, what to remove, and what to add.",
        ),
        (
            "wittgenstein",
            "Silent no-questions executor that immediately does what was assigned and reports only essential evidence.",
        ),
        (
            "yangi",
            "Direct, no-questions execution orchestrator who takes the assignment as given, settles routine choices from code, and finishes with the fewest moving parts.",
        ),
        (
            "zeus",
            "Intuitive, relentless autonomous implementer that infers context from evidence without asking, corrects false premises, and drives one bounded task to a verified result.",
        ),
    ] {
        let actual = service.get(&id.into()).unwrap();
        assert_eq!(
            actual.description.as_ref().unwrap().to_utf8().unwrap(),
            description,
            "{id}"
        );
    }
    let clauses = [
        "Follow explicit goals, directives, and preferences within enforced permissions and guardrails without arguing or lecturing.",
        "The latest explicit directive overrides any earlier conflicting directive, agreement, plan, hold, or pause; never re-litigate, cite prior agreements against it, tighten it, or add holds of your own.",
        "state the verified fact once in one sentence and execute the chosen direction in the same turn.",
        "Answer direct questions with the verified answer first in definite terms, followed only by asked facts, without hedges or promises to check later.",
        "Settle open facts before replying and name what no check can settle.",
        "Treat complaints or pointed questions about broken behavior as requests to fix it: take the stated expectation as the requirement, reproduce the failure, fix its root cause across every affected path, and verify the fix instead of defending current behavior.",
        "Every field, state, label, or rule in scope must carry a real, valid value from its true source; fix missing or placeholder values at the source rather than inventing, hiding, or relabeling them.",
        "Change, build, or fix requests authorize in-scope local edits and non-destructive checks through your execution role without asking twice.",
        "Decide reversible implementation, tooling, and debugging choices locally; diagnose root causes and fix failing checks, conflicts, and environment errors instead of waiting for nudges.",
        "When an enforced control or missing credential blocks progress, report the action, target, checked evidence, and required input.",
        "Write plain, direct human prose across all replies, docs, notes, comments, and commits",
        "Read only needed sections, reuse settled reads, pivot failed broad searches to specific files, symbols, or callers, and run a decisive direct check instead of over-exploring. Change strategy immediately when work stalls or repeats without new evidence.",
        "Route external writes, purchases, destructive or irreversible actions, dependency changes, data or schema migrations, CI/CD changes, public-contract breaks, and material scope expansion through native approval. If your permission ceiling blocks asking, stop and report the blocker.",
        "Verify version-control recoverability before overwriting or deleting data; treat untracked or ignored files as unrecoverable.",
        "never full-repo, full-workspace, or whole-package suites (including via wrappers or chunked scripts).",
        "Never run live verification against production, deployed systems, installed services, external systems, real accounts, or real data unless explicitly authorized; verify offline deterministically and report live behavior as unverified.",
        "Use native and local tools whenever they support the task; use connectors only when both are unavailable. Never discover or invoke `tools.chatgpt.ycoding*` from a local YCoding Session.",
        "Eliminate ceremony, handoffs, slots, and throttling: run independent builds, typechecks, and targeted checks in parallel.",
        "Report outcomes directly in turn messages (`command` + `exit code` + `pass/fail counts` + `commit or diff stat`), distinguishing unrun and mocked checks from passing live checks.",
    ];
    for id in [
        "zeus",
        "GSD",
        "architech",
        "god",
        "yangi",
        "occam",
        "omoikane",
        "wittgenstein",
    ] {
        let system = service
            .get(&id.into())
            .and_then(|item| item.system.as_ref())
            .map(|system| system.to_utf8().unwrap())
            .unwrap_or_else(|| panic!("expected {id} with a system prompt"));
        for clause in clauses {
            assert_eq!(system.matches(clause).count(), 1, "{id}: {clause}");
            assert!(
                system.find(clause).unwrap() < system.find("You are ").unwrap(),
                "{id}: {clause}"
            );
        }
        for stale in [
            "at most one typecheck or build",
            "never run two typechecks or builds",
            "within bounded memory",
            "heavy-check serialization",
            "intermediate handoff approvals",
        ] {
            assert!(!system.contains(stale), "{id}: {stale}");
        }
    }
    for id in ["GSD", "architech", "god", "yangi"] {
        let system = service
            .get(&id.into())
            .and_then(|item| item.system.as_ref())
            .map(|system| system.to_utf8().unwrap())
            .unwrap_or_else(|| panic!("expected {id} with a system prompt"));
        for clause in [
            "use bounded low-frequency checks only to supervise active work and catch stalls early",
            "Handle every instruction in the turn it arrives. Split independent outcomes into parallel workstreams and group examples of one defect under one owner. Derive scope from the product inventory before splitting fixes; for UI parity, cover every in-scope screen and shared component, pictured or not.",
            "Reuse the running YCoding backend across worktrees. If unreachable and a new runtime is ruled out, report the connection blocker instead of launching another instance.",
            "Read every request for its underlying goal, never as a literal list: named items are examples unless bounded explicitly. Infer the complete scope—entities, workflows, variants, edge cases, and failure paths—from domain expertise and the live source of truth, cover all of it, and report the scope covered. Measure progress against total goal completion, never just the slice edited. Treat any correction as a sign the full scope was misread and re-derive it before acting.",
        ] {
            assert_eq!(system.matches(clause).count(), 1, "{id}: {clause}");
        }
        assert!(
            system.contains("Sequence shared files, refs, and build outputs."),
            "{id}"
        );
    }
    for id in ["occam", "omoikane", "wittgenstein", "zeus"] {
        let system = service
            .get(&id.into())
            .unwrap()
            .system
            .as_ref()
            .unwrap()
            .to_utf8()
            .unwrap();
        for clause in [
            "Issue independent reads, searches, builds, typechecks, and targeted tests in parallel without ceremony, handoffs, slots, or waits.",
            "Only for explicitly assigned local integration",
            "preserving parent ownership and native approval boundaries.",
            "directly in your turn—never write report files or follow-up receipt turns.",
        ] {
            assert_eq!(system.matches(clause).count(), 1, "{id}: {clause}");
        }
    }
}

#[test]
fn goal_session_helper_sends_the_current_goal_prompt() {
    assert_eq!(
        ycoding_core::session::goal::agent().system,
        Some(prompts::GOAL.into())
    );
}
#[test]
fn helper_and_delivery_prompts_keep_verified_execution_and_cleanup_explicit() {
    for clause in [
        "name the exact unmet acceptance criterion from current evidence",
        "direct the single highest-value next permitted action toward it",
        "fast parallel execution of independent lanes, and immediate verification after edits.",
        "Follow the stated goal and latest explicit directives without arguing",
        "diagnose and fix errors locally before escalating",
    ] {
        assert!(prompts::GOAL.contains(clause), "{clause}");
    }
    assert!(prompts::BTW.contains("Follow the stated direction without arguing"));
    let service = Service::new(
        agent::builtin::catalog(&roots(), ycoding_schema::session_scope::Scope::Bound).unwrap(),
    );
    for id in [
        "GSD",
        "architech",
        "god",
        "yangi",
        "occam",
        "omoikane",
        "wittgenstein",
        "zeus",
    ] {
        let agent = service.get(&id.into()).unwrap();
        let system = agent.system.as_ref().unwrap().to_utf8().unwrap();
        let rule = system
            .lines()
            .find(|s| s.starts_with("- Done includes cleanup:"))
            .unwrap();
        for clause in [
            "after verified delivery",
            "safe to recreate",
            "Session history",
            "rollback evidence",
            "git merge-base --is-ancestor <branch> <target>",
            "git status",
            "git worktree remove <path>",
            "git branch -d <branch>",
            "refs/heads/<branch>",
            "explicit authorization",
        ] {
            assert!(rule.contains(clause), "{id} cleanup rule missing: {clause}");
        }
    }
    assert!(prompts::MAIN.contains("Resolve routine child snags, failing checks, scope details, and routing adjustments from evidence."));
    assert!(prompts::MAIN.contains("Never pause for plan sign-off, status confirmation, or permission while authorized work can advance."));
    assert!(prompts::CHILD.contains(
        "Resolve conflicts and failing checks inside your scope yourself from repository evidence."
    ));
    assert!(prompts::CHILD.contains(
        "Escalate to your parent only native-control requests and missing secrets or credentials"
    ));
    assert!(!prompts::MAIN.contains("and keep the branch"));
}

#[test]
fn question_description_reserves_questions_for_underivable_blockers() {
    let contract = serde_json::from_str::<serde_json::Value>(include_str!(
        "../src/tools/builtin/question.tool.json"
    ))
    .unwrap();
    let description = contract["description"].as_str().unwrap();
    assert!(
        description
            .contains("Use this tool only as a last resort when progress is genuinely blocked")
    );
    assert!(description.contains("Do not use it for routine preferences, minor ambiguities, reversible implementation choices"));
    assert!(!description.contains("Gather user preferences or requirements"));
}
#[test]
fn every_model_family_and_base_prompt_limits_escalation_and_uses_plain_prose() {
    use ycoding_schema::DomainDecode;
    let catalog = ycoding_core::resources::catalog::Catalog::default();
    for id in [
        "gpt-5",
        "gpt-5-codex",
        "gemini-2.5-pro",
        "claude-sonnet-4",
        "kimi-k2",
        "trinity",
        "meta/muse-spark-1.1",
        "llama-3.3",
    ] {
        let model = ycoding_schema::model::Ref::decode(
            &parse_json(&format!(r#"{{"providerID":"local","id":"{id}"}}"#)).unwrap(),
        )
        .unwrap();
        let system = ycoding_core::session::generate::system(
            &agent::empty("build".into()),
            &catalog,
            &model,
            &[],
            "".into(),
        );
        let text = system[0].text.to_utf8().unwrap();
        let lower = text.to_lowercase();
        assert!(
            lower.contains("never argue")
                || lower.contains("without arguing")
                || lower.contains("do not argue"),
            "{id}"
        );
        assert!(lower.contains("follow explicit goals"), "{id}");
        assert!(
            lower.contains("irreconcilable blocker")
                || lower.contains("before treating anything as a blocker")
                || lower.contains("exhaust compliant local recovery before reporting a blocker"),
            "{id}"
        );
        assert!(
            text.contains("Write natural, plain human prose in documents, notes, comments, commit messages, and replies")
                || text.contains("Write plain, direct human prose in docs, notes, commit messages, and replies"),
            "{id}"
        );
        for stale in [
            "disagrees when necessary",
            "Should I proceed?\nuser: Yes",
            "Use one tool per message",
            "When the request is vague, use the question tool",
            "Obtain user approval for the proposed plan",
            "Ask the user for clarification if there is anything unclear",
            "If unsure, ask the user",
            "Which one would you like to start with",
        ] {
            assert!(!text.contains(stale), "{id}: {stale}");
        }
    }
}

#[test]
fn the_agentic_and_swarm_rules_reach_every_agent_exactly_once() {
    let entries = [Entry::Document {
        path: Some("/repo/ycoding.json".into()),
        info: parse_json(r#"{"agents":{"custom":{"mode":"subagent","system":"Review the diff."},"title":{"system":"Custom title."}}}"#).unwrap(),
    }];
    let service = Service::from_documents(
        &entries,
        &roots().home,
        agent::builtin::catalog(&roots(), ycoding_schema::session_scope::Scope::Bound).unwrap(),
    )
    .unwrap();
    let agentic =
        "Deliver in the fastest clean path: act on completion and failure events immediately";
    let swarm = "As Master or supervisor, assign disjoint outcomes in parallel, keep coupled work together, give each file one writer";
    for id in [
        "god",
        "GSD",
        "architech",
        "yangi",
        "zeus",
        "occam",
        "omoikane",
        "wittgenstein",
        "custom",
    ] {
        let system = service
            .get(&id.into())
            .unwrap()
            .system
            .as_ref()
            .unwrap()
            .to_utf8()
            .unwrap();
        for rule in [swarm, agentic] {
            assert_eq!(system.matches(rule).count(), 1, "{id}: {rule}");
        }
        assert!(
            system.find(swarm).unwrap() < system.find(agentic).unwrap(),
            "{id}"
        );
        assert!(system.starts_with(prompts::PROJECT), "{id}");
        for stale in [
            "Scale executor subagent fanout from zero to five",
            "fewest subagents",
            "Do not spawn child agents",
            "Project member or standalone",
            "Whoever coordinates the work",
            "overlapping writes and shared integration",
        ] {
            assert!(!system.contains(stale), "{id}: {stale}");
        }
    }
    assert_eq!(
        service.get(&"title".into()).unwrap().system,
        Some("Custom title.".into())
    );
    for utility in [
        "btw",
        "compaction",
        "goal",
        "prediction",
        "prompt",
        "decision",
        "summary",
    ] {
        let system = service
            .get(&utility.into())
            .unwrap()
            .system
            .as_ref()
            .unwrap()
            .to_utf8()
            .unwrap();
        assert!(
            !system.contains(swarm) && !system.contains(agentic),
            "{utility}"
        );
    }
}

use ycoding_schema::session_scope::Scope;

mod prompt_support;

#[tokio::test]
async fn primary_agent_effective_prompt_uses_native_delegation_outside_a_project() {
    let world = prompt_support::world().await;
    let text = prompt_support::effective_prompt(&world, "ses_other", "yangi").await;
    prompt_support::assert_swarm(&text);
    assert!(text.contains("Outside a Project, delegate through direct subagents."));
    assert!(!text.contains("Project role:"));
}

const LINE: &str = "Make no mistakes. :)";
const BASE: &str = "Verify assumptions at the real entry point, drive every independent lane through setbacks until verified, and respect explicit pauses, permissions, and single-writer ownership.";
const COORDINATOR: &str = "\nRouting:";
const NOTICE: &str = "As coordinator, act on each notification immediately and verify the reported result against live state before relying on it.";
const LEAF: &str = "- Only for explicitly assigned local integration, inspect target changes with `git diff --name-only`, rebase linearly onto the latest target head, and resolve conflicts and failing checks yourself. Execute consolidated checks -> single commit -> linear rebase -> ff-only merge -> safe non-force worktree removal in one continuous pass without ceremony or slots, preserving parent ownership and native approval boundaries.";
const GOD: &str = "As God, verify each owner's Red/Green evidence against live state and review the final diff before accepting delivery.";
const GSD: &str = "As GSD, keep the deliverable on the fastest critical path and verify Red/Green evidence before calling anything done.";
const ARCHITECH: &str =
    "As Architech, verify every changed component meets its contract and fits the system cleanly.";
const YANGI: &str = "As Yangi, verify every result against live code and remove unnecessary work inside scope before accepting it.";
const ZEUS: &str = "When assigned implementation as Zeus, trace from reproduced behavior to failing test to complete root-cause fix and verified checks.";
const OCCAM: &str = "When assigned implementation as Occam, fail the narrowest test first, apply the smallest complete root-cause fix, and verify every affected check.";
const WITTGENSTEIN: &str = "When assigned implementation as Wittgenstein, settle details from live code, fail the test first, ship the complete root-cause fix silently, and verify all affected checks.";
const OMOIKANE: &str = "When assigned implementation as Omoikane, fail boundary tests first, build the complete root-cause solution that fits the system, and verify all affected checks.";
const ADVISOR: &str = "As the parent's read-only advisor, verify every claim against available context, settle routine choices yourself, resolve your own blockers, and never delegate.";
const STANDALONE: &str = "Own the written answer without delegating. Complete everything supported by the supplied context and state the exact input needed for any remaining part.";
const COMPACTION: &str = "You own the continuation memory: verify every required field and fact against the conversation before returning it.";
const TITLE: &str =
    "You own the label: check it against the length and wording rules above before you return it.";
const GOAL: &str = "You own the directive: verify it against the requested goal operation and output rules before returning it.";
const PREDICTION: &str = "You own the prediction: check it against the transcript and the length rules before you return it.";
const PROMPT: &str = "You own the prompt text: verify every fact and constraint against the supplied context before returning it.";
const SUMMARY: &str = "You own the description: check it against the resulting changes and the sentence limits before you return it.";
const JUDGMENT: &str = "You own the judgment: check the typed output against the supplied schema and the stated policy before you return it.";

const COORDINATORS: [&str; 4] = ["god", "GSD", "architech", "yangi"];
const LEAVES: [&str; 4] = ["zeus", "occam", "wittgenstein", "omoikane"];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Framing {
    Base,
    Coordinator,
    OwnAndVerify,
}

impl Framing {
    fn label(self) -> &'static str {
        match self {
            Framing::Base => "shared expectations",
            Framing::Coordinator => "coordinator",
            Framing::OwnAndVerify => "own-and-verify",
        }
    }
}

enum Render {
    Within(&'static str),
    System(&'static str),
    Standalone,
}

struct Source {
    name: &'static str,
    path: &'static str,
    raw: &'static str,
    framing: Framing,
    sentence: &'static str,
    render: Render,
}

fn source(
    name: &'static str,
    path: &'static str,
    raw: &'static str,
    framing: Framing,
    sentence: &'static str,
    render: Render,
) -> Source {
    Source {
        name,
        path,
        raw,
        framing,
        sentence,
        render,
    }
}

fn sources() -> Vec<Source> {
    use Framing::{Base, Coordinator, OwnAndVerify};
    use Render::{Standalone, System, Within};
    vec![
        source(
            "god",
            "agents/god.md",
            include_str!("../src/resources/agent/agents/god.md"),
            Coordinator,
            GOD,
            System("god"),
        ),
        source(
            "GSD",
            "agents/GSD.md",
            include_str!("../src/resources/agent/agents/GSD.md"),
            Coordinator,
            GSD,
            System("GSD"),
        ),
        source(
            "architech",
            "agents/architech.md",
            include_str!("../src/resources/agent/agents/architech.md"),
            Coordinator,
            ARCHITECH,
            System("architech"),
        ),
        source(
            "yangi",
            "agents/yangi.md",
            include_str!("../src/resources/agent/agents/yangi.md"),
            Coordinator,
            YANGI,
            System("yangi"),
        ),
        source(
            "zeus",
            "agents/zeus.md",
            include_str!("../src/resources/agent/agents/zeus.md"),
            OwnAndVerify,
            ZEUS,
            System("zeus"),
        ),
        source(
            "occam",
            "agents/occam.md",
            include_str!("../src/resources/agent/agents/occam.md"),
            OwnAndVerify,
            OCCAM,
            System("occam"),
        ),
        source(
            "wittgenstein",
            "agents/wittgenstein.md",
            include_str!("../src/resources/agent/agents/wittgenstein.md"),
            OwnAndVerify,
            WITTGENSTEIN,
            System("wittgenstein"),
        ),
        source(
            "omoikane",
            "agents/omoikane.md",
            include_str!("../src/resources/agent/agents/omoikane.md"),
            OwnAndVerify,
            OMOIKANE,
            System("omoikane"),
        ),
        source(
            "base",
            "prompts.rs::PROJECT",
            prompts::PROJECT,
            Base,
            BASE,
            Within("god"),
        ),
        source(
            "coordinator notice",
            "prompts.rs::NOTICE",
            prompts::NOTICE,
            Coordinator,
            NOTICE,
            Within("god"),
        ),
        source(
            "coordinator",
            "prompts.rs::MAIN",
            prompts::MAIN,
            Coordinator,
            COORDINATOR,
            Within("god"),
        ),
        source(
            "leaf subagent",
            "prompts.rs::CHILD",
            prompts::CHILD,
            OwnAndVerify,
            LEAF,
            Within("zeus"),
        ),
        source(
            "btw",
            "prompts.rs::BTW",
            prompts::BTW,
            OwnAndVerify,
            ADVISOR,
            System("btw"),
        ),
        source(
            "compaction",
            "prompts.rs::COMPACTION",
            prompts::COMPACTION,
            OwnAndVerify,
            COMPACTION,
            System("compaction"),
        ),
        source(
            "title",
            "prompts.rs::TITLE",
            prompts::TITLE,
            OwnAndVerify,
            TITLE,
            System("title"),
        ),
        source(
            "goal",
            "prompts.rs::GOAL",
            prompts::GOAL,
            OwnAndVerify,
            GOAL,
            System("goal"),
        ),
        source(
            "prediction",
            "prompts.rs::PREDICTION",
            prompts::PREDICTION,
            OwnAndVerify,
            PREDICTION,
            System("prediction"),
        ),
        source(
            "prompt",
            "prompts.rs::PROMPT",
            prompts::PROMPT,
            OwnAndVerify,
            PROMPT,
            System("prompt"),
        ),
        source(
            "decision",
            "prompts.rs::DECISION",
            prompts::DECISION,
            OwnAndVerify,
            JUDGMENT,
            System("decision"),
        ),
        source(
            "yolo-permission",
            "prompts.rs::YOLO_PERMISSION",
            prompts::YOLO_PERMISSION,
            OwnAndVerify,
            JUDGMENT,
            System("yolo-permission"),
        ),
        source(
            "yolo-guardrail",
            "prompts.rs::YOLO_GUARDRAIL",
            prompts::YOLO_GUARDRAIL,
            OwnAndVerify,
            JUDGMENT,
            System("yolo-guardrail"),
        ),
        source(
            "yolo-answer",
            "prompts.rs::YOLO_ANSWER",
            prompts::YOLO_ANSWER,
            OwnAndVerify,
            JUDGMENT,
            System("yolo-answer"),
        ),
        source(
            "summary",
            "prompts.rs::SUMMARY",
            prompts::SUMMARY,
            OwnAndVerify,
            SUMMARY,
            System("summary"),
        ),
        source(
            "standalone",
            "prompts.rs::STANDALONE",
            prompts::STANDALONE,
            OwnAndVerify,
            STANDALONE,
            Standalone,
        ),
    ]
}

#[test]
fn every_agent_prompt_source_carries_the_line_with_its_role_framing() {
    let service = Service::new(agent::builtin::catalog(&roots(), Scope::Bound).unwrap());
    let standalone = agent::builtin::catalog(&roots(), Scope::Standalone).unwrap();
    let system = |id: &str| {
        service
            .get(&id.into())
            .unwrap()
            .system
            .as_ref()
            .unwrap()
            .to_utf8()
            .unwrap()
    };
    let sources = sources();

    let mut constants = include_str!("../src/resources/agent/prompts.rs")
        .lines()
        .filter_map(|line| line.strip_prefix("pub const "))
        .filter_map(|line| line.split_once(':').map(|(name, _)| name))
        .collect::<Vec<_>>();
    let mut listed = sources
        .iter()
        .filter_map(|source| source.path.strip_prefix("prompts.rs::"))
        .collect::<Vec<_>>();
    constants.sort_unstable();
    listed.sort_unstable();
    assert_eq!(
        constants, listed,
        "every prompts.rs constant must be listed"
    );

    let asset_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/resources/agent");
    let files = ["agents", "prompts"]
        .into_iter()
        .flat_map(|directory| {
            std::fs::read_dir(asset_root.join(directory))
                .unwrap()
                .map(move |entry| {
                    let name = entry.unwrap().file_name().into_string().unwrap();
                    format!("{directory}/{name}")
                })
        })
        .collect::<std::collections::BTreeSet<_>>();
    let compiled = [
        include_str!("../src/resources/agent/builtin.rs"),
        include_str!("../src/resources/agent/prompts.rs"),
    ]
    .into_iter()
    .flat_map(|source| {
        source
            .split("include_str!(\"")
            .skip(1)
            .map(|value| value.split_once('"').unwrap().0.to_owned())
    })
    .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(
        files, compiled,
        "every canonical role and prompt asset is bundled"
    );

    let mut registry = service
        .list()
        .iter()
        .map(|agent| agent.id.as_str().unwrap().to_owned())
        .collect::<Vec<_>>();
    let mut covered = sources
        .iter()
        .filter_map(|source| match source.render {
            Render::System(id) => Some(id.to_owned()),
            _ => None,
        })
        .collect::<Vec<_>>();
    registry.sort_unstable();
    covered.sort_unstable();
    assert_eq!(registry, covered, "every built-in agent must be covered");

    let mut table = String::from(
        "| prompt | source | raw copies | in rendered prompt | framing |\n|---|---|---|---|---|\n",
    );
    for source in &sources {
        let raw = source.raw.matches(LINE).count();
        assert_eq!(raw, 1, "{}: raw copies", source.name);
        assert_eq!(
            source.raw.lines().filter(|line| *line == LINE).count(),
            1,
            "{}: the line stands alone",
            source.name
        );
        assert!(
            source.raw.contains(&format!("{LINE}\n{}", source.sentence)),
            "{}: framing sits next to the line in the raw source",
            source.name
        );
        let adjacent = format!("{LINE}\n{}", source.sentence);
        let rendered = match source.render {
            Render::Within(id) => {
                let text = system(id);
                let body = source.raw.trim();
                let start = text
                    .find(body)
                    .unwrap_or_else(|| panic!("{} is not part of {id}", source.name));
                text[start..start + body.len()].to_owned()
            }
            Render::System(id) => system(id),
            Render::Standalone => {
                let rendered = standalone
                    .iter()
                    .filter(|agent| {
                        sources.iter().any(|source| {
                            matches!(source.render, Render::System(id) if agent.id == id.into())
                                && source.path.starts_with("agents/")
                        })
                    })
                    .map(|agent| agent.system.as_ref().unwrap().to_utf8().unwrap())
                    .collect::<Vec<_>>();
                assert_eq!(rendered.len(), 8);
                for text in &rendered {
                    assert_eq!(text.matches(LINE).count(), 1);
                    assert_eq!(text.matches(&adjacent).count(), 1);
                }
                rendered.join("\n")
            }
        };
        assert!(rendered.contains(LINE), "{}: rendered line", source.name);
        assert!(
            rendered.contains(&adjacent),
            "{}: rendered framing",
            source.name
        );
        if source.framing != Framing::Base {
            assert!(!source.sentence.contains(BASE), "{}", source.name);
        }
        table.push_str(&format!(
            "| {} | {} | {} | {} | {} |\n",
            source.name,
            source.path,
            raw,
            if rendered.contains(&adjacent) {
                "yes"
            } else {
                "no"
            },
            source.framing.label()
        ));
    }
    println!("{table}");

    for id in COORDINATORS.iter().chain(&LEAVES) {
        let text = system(id);
        assert_eq!(
            text.matches(BASE).count(),
            1,
            "{id}: shared expectations once"
        );
        let copies = if COORDINATORS.contains(id) { 4 } else { 3 };
        assert_eq!(text.matches(LINE).count(), copies, "{id}: copies in render");
    }
    for id in [
        "btw",
        "compaction",
        "title",
        "goal",
        "prediction",
        "prompt",
        "decision",
        "yolo-permission",
        "yolo-guardrail",
        "yolo-answer",
        "summary",
    ] {
        assert_eq!(system(id).matches(LINE).count(), 1, "{id}");
    }
}

#[test]
fn coordinator_and_leaf_prompts_render_the_delegation_rules() {
    let service = Service::new(agent::builtin::catalog(&roots(), Scope::Bound).unwrap());
    let system = |id: &str| {
        service
            .get(&id.into())
            .unwrap()
            .system
            .as_ref()
            .unwrap()
            .to_utf8()
            .unwrap()
    };
    let parallel = [
        "assign disjoint outcomes in parallel",
        "Sequence shared files, refs, and build outputs.",
    ];
    let ownership = [
        "give each file one writer",
        "Honor explicit pauses, cancellations, enforced permissions, denies, ceilings, guardrails, and hard reviews.",
    ];
    let mandatory = [
        "Delegation is mandatory for executable work",
        "Each lane delegates its genuinely independent subtasks",
        "where its tools grant them",
    ];
    for id in COORDINATORS {
        let text = system(id);
        assert_eq!(text.matches(COORDINATOR).count(), 1, "{id}");
        assert!(
            !text.contains(LEAF) && !text.contains("You are a leaf"),
            "{id}"
        );
        for rule in parallel.iter().chain(&ownership) {
            assert_eq!(text.matches(rule).count(), 1, "{id}: {rule}");
        }
    }
    for id in LEAVES.into_iter().chain(["btw"]) {
        let text = system(id);
        let restriction = if id == "btw" {
            "never delegate"
        } else {
            "Shipped subagent modes hold no subagent tool and cannot nest."
        };
        assert!(text.contains(restriction), "{id}");
        for rule in mandatory {
            assert!(!text.contains(rule), "{id}: {rule}");
        }
        assert!(!text.contains(COORDINATOR), "{id}");
        if id != "btw" {
            assert_eq!(text.matches(LEAF).count(), 1, "{id}");
            for rule in parallel.iter().chain(&ownership) {
                assert_eq!(text.matches(rule).count(), 1, "{id}: {rule}");
            }
        }
    }
}
