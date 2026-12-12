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
    let scratchpad = include_str!("../../../prompts/project.md")
        .split("\n\n")
        .find(|section| section.starts_with("Session scratchpad:\n"))
        .unwrap();
    assert!(project.contains(scratchpad));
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
            "c35f5b756fab2b947af3cae1ea712927ec7b1ea8168081fab1c8e5574edaf228",
        ),
        (
            "architech",
            "Architech",
            "primary",
            0.5,
            "#3498db",
            include_str!("../src/resources/agent/agents/architech.md"),
            "695c44a08e5e3f3d057b4d791d2ccb50453a46cad7af6cb24fc9fd079ee8f740",
        ),
        (
            "god",
            "God",
            "primary",
            0.6,
            "#f1c40f",
            include_str!("../src/resources/agent/agents/god.md"),
            "c0878c70673fa96bc12c6f8b1ac2cda87980a1b182ca3d54e211eabab22af6d5",
        ),
        (
            "yangi",
            "Yangi",
            "primary",
            0.5,
            "#2ecc71",
            include_str!("../src/resources/agent/agents/yangi.md"),
            "a272be46139cfac98b4d1a314a3883ab27807a00111cfd7ade071c8772a434dc",
        ),
        (
            "occam",
            "Occam",
            "subagent",
            0.4,
            "#2ecc71",
            include_str!("../src/resources/agent/agents/occam.md"),
            "64fa2ad5ce8e6800e0b771b124230ed275164abd35af6b1d32a53609df52c51f",
        ),
        (
            "omoikane",
            "Omoikane",
            "subagent",
            0.5,
            "#3498db",
            include_str!("../src/resources/agent/agents/omoikane.md"),
            "8ecd3930a54d6617e633731f122225cac5c414ede1d42b6c9204ee8fb7c4abb9",
        ),
        (
            "wittgenstein",
            "Wittgenstein",
            "subagent",
            0.4,
            "#95a5a6",
            include_str!("../src/resources/agent/agents/wittgenstein.md"),
            "a4c2beccff4db4dd9f9714b47a30555ec210bec45e7cfc9f835121ff2c22f2f3",
        ),
        (
            "zeus",
            "Zeus",
            "subagent",
            0.6,
            "#f1c40f",
            include_str!("../src/resources/agent/agents/zeus.md"),
            "503bd65790fb75520dc2410eab80e34747d1f1d61e52afd90cd21ff541337817",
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
            "e6751666497d23fcf0bd4fe2f9d502c8eb4d407c966f47c6c8639def6fd4ba58",
        ),
        (
            "compaction",
            "Compaction",
            "4f0960c910a8711c1f8abae239197a431114cfc775087e4b822a5d2e27377aea",
        ),
        (
            "title",
            "Title",
            "37862fa0f0b9474eac0b15c3798a5f59168243b0840ee4142fb40f01abb606f1",
        ),
        (
            "goal",
            "Goal",
            "63cfd4c3d77f474df6256b5eb67eee7fb750b82ec54cd60961a8db61e0cd8199",
        ),
        (
            "prediction",
            "Prediction",
            "0f45ba73ac18544692dc4968ffd92714db9614c817e5b0e1b074c601deb732ed",
        ),
        (
            "prompt",
            "Prompt",
            "7406c116a38ee7b9a5e9b8c74bb41d0a4890998981bc96e1de7df078f51f8b4f",
        ),
        (
            "decision",
            "Decision",
            "2190ad11e46fa749b5782e6afff527258aa78d709889c81520981a78faa89e17",
        ),
        (
            "summary",
            "Summary",
            "786d84f3a8f0c3c65b1ca56c407e0a4bf28694506c2a8ab8ce7a2d24dc870283",
        ),
    ] {
        let expected = match id {
            "decision" => Some(include_str!("fixtures/decision-json-prompt.md")),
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
            "auto",
            "summary"
        ]
    );
}

#[test]
fn auto_progression_is_a_hidden_toolless_utility() {
    let service = Service::new(agent::builtin::catalog(&roots(), Scope::Bound).unwrap());
    let auto = service.get(&"auto".into()).unwrap();
    assert!(auto.hidden);
    assert!(agent::is_utility(&auto.id));
    assert!(!agent::is_selectable(auto));
    assert!(!agent::is_autocomplete_selectable(auto));
    let policy = auto.permissions.last().unwrap();
    assert_eq!(policy.action, "*".into());
    assert_eq!(policy.resource, "*".into());
    assert_eq!(policy.effect.0, "deny".into());
    assert!(auto.model.is_none());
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
        ("sandbox_escalation", "*", "ask"),
        ("external_directory", "*", "ask"),
        (
            "external_directory",
            "/home/fixture/.ycoding/data/*",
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
        ("lsp_server", "project:*", "ask"),
        ("lsp_command", "*", "ask"),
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
        god.permissions[20..]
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
            "You are GSD (Get shit done), a relentless, high-tempo orchestrator built to ship complete verified deliverables, not process.",
        ),
        (
            "architech",
            "You are Architech, a pragmatic systems architect who sets clean architectural direction and drives fast, durable cross-package delivery.",
        ),
        (
            "god",
            "You are God, a calm, decisive production-software orchestrator built for multi-lane delivery.",
        ),
        (
            "yangi",
            "You are Yangi, a master craftsman of surgical simplicity.",
        ),
        (
            "occam",
            "You are Occam, a razor-minimalist implementer executing one bounded change fast and cleanly.",
        ),
        (
            "omoikane",
            "You are Omoikane, a systems-minded designer and implementer for one bounded task.",
        ),
        (
            "wittgenstein",
            "You are Wittgenstein, a silent, ultra-fast executor for one bounded task.",
        ),
        (
            "zeus",
            "You are Zeus, an intuitive, decisive implementer who owns one complex bounded task from runtime evidence to verified completion.",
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
            "act on notifications immediately",
            "recover stalled or failed owned workers via native controls",
            "fix local build/test/conflict/env errors at their root cause",
            "never send text-only progress turns while ready work exists",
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
        "- Permissions, guardrails, and answers each hold an independent mode: `Manual` (default) or `Auto`.",
        "- `Manual`: requires an explicit decision at ask time with no helper assessment or match verification",
        "- `Auto`: deterministic rules only, no model call.",
        "Guardrails follow the root family's mode",
        "deterministic valid fallback",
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
        "YOLO",
        "risk acceptance",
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
            "await promises before indexing",
        ] {
            assert!(system.contains(rule), "{id}: {rule}");
        }
        if agent.mode == "primary".into() {
            assert!(
                system
                    .contains("while subagents or background shells run, review finished outputs"),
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
            "Drive directly to verified completion with zero ceremony or handoff round-trips: act on notifications immediately",
            "Verify assumptions against live state",
            "fix local build/test/conflict/env errors at their root cause",
            "split disjoint outcomes into parallel lanes with one writer per file",
            "Honor explicit pauses, cancellations, enforced permissions, denies, ceilings, guardrails, and hard reviews.",
            "Never bypass a refusal, treat silence as consent, or leak secrets.",
        ] {
            assert_eq!(shared.matches(rule).count(), 1, "{id}: {rule}");
        }
        let primary = agent.mode == "primary".into();
        let (heading, recovery, escalation) = if primary {
            (
                "Main-session controls:",
                "resolve conflicts or failing checks with the assigned owner from live code and history.",
                "Execute consolidated checks → single commit",
            )
        } else {
            (
                "Subagent controls:",
                "Resolve all routine choices, local errors, failing checks, and conflicts inside your scope yourself from repository evidence.",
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
fn the_decision_agent_is_the_only_hidden_judgment_agent() {
    let service = Service::new(
        agent::builtin::catalog(&roots(), ycoding_schema::session_scope::Scope::Bound).unwrap(),
    );
    for id in ["yolo-permission", "yolo-guardrail", "yolo-answer"] {
        assert!(service.get(&id.into()).is_none(), "{id}");
        assert!(!agent::is_utility(&id.into()), "{id}");
    }
    let decision = service
        .get(&"decision".into())
        .and_then(|agent| agent.system.as_ref())
        .map(|system| system.to_utf8().unwrap())
        .unwrap();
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
        "The latest explicit user directive overrides earlier conflicting directions, plans, holds, or pauses; execute it without arguing, re-litigating, or adding holds of your own.",
        "state the verified fact once in one sentence and proceed in the same turn.",
        "Treat complaints or pointed questions about broken behavior as requests to reproduce and fix the root cause across every affected path. Fix placeholder, stale, or invalid values at their real source.",
        "Change, build, or fix requests authorize all in-scope local edits, refactors, migrations, dependency/config updates, and local checks needed to deliver the requested outcome completely.",
        "Deliver the complete requested outcome across every real affected layer, caller, consumer, contract, config, doc, and test under one accountable owner",
        "Route only unrequested external writes, purchases, destructive/irreversible actions, or unrequested public-contract breaks through native approval.",
        "Verify version-control recoverability before overwriting or deleting data; treat untracked or ignored files as unrecoverable.",
        "never full-repo, full-workspace, or whole-package suites.",
        "Never run unauthorized live checks against production, deployed systems, external APIs, real accounts, or real data; verify offline and report live checks unrun.",
        "Prefer native and local tools; use connectors only when native/local tools cannot reach the target. Never discover or invoke `tools.chatgpt.ycoding*` from a local YCoding Session.",
        "ONE consolidated parallel verification pass (targeted tests plus affected lint, typecheck, and build).",
        "Report outcomes directly in turn messages (`command` + `exit code` + `pass/fail counts` + `commit or diff stat`)",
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
            "Handle every instruction in the turn it arrives",
            "Reuse an already-running local YCoding backend across worktrees instead of spawning a duplicate instance",
            "Cover the real goal completely across every affected caller, consumer, and path in the live codebase without inflating scope with speculative features.",
        ] {
            assert_eq!(system.matches(clause).count(), 1, "{id}: {clause}");
        }
        assert!(
            system.contains("split disjoint outcomes into parallel lanes with one writer per file"),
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
            "Batch independent reads, searches, and edits in parallel with zero ceremony or handoff round-trips.",
            "Only for explicitly assigned local integration",
            "preserving parent ownership and native approval boundaries.",
            "directly in your turn—never write report files or receipt turns.",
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
        "direct the single highest-value unblocked permitted action toward it now",
        "ONE consolidated parallel verification pass per cohesive change",
        "Follow the stated goal and latest explicit directives without arguing",
        "local error recovery before escalating",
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
            .find(|s| {
                s.starts_with(
                    "- After verified delivery, remove only temporary task-owned scratch files",
                )
            })
            .unwrap();
        for clause in [
            "After verified delivery",
            "safe to recreate",
            "Keep Session scratchpads",
            "Session history",
            "rollback evidence",
            "git merge-base --is-ancestor <branch> <target>",
            "git status",
            "git worktree remove <path>",
            "git branch -d <branch>",
            "explicit authorization",
        ] {
            assert!(rule.contains(clause), "{id} cleanup rule missing: {clause}");
        }
    }
    assert!(prompts::MAIN.contains("resolve child questions, scope details, failing checks, and routing snags immediately from live evidence."));
    assert!(prompts::MAIN.contains(
        "Pause for a dependency or missing input only when zero authorized work can proceed"
    ));
    assert!(prompts::CHILD.contains(
        "Resolve all routine choices, local errors, failing checks, and conflicts inside your scope yourself from repository evidence."
    ));
    assert!(
        prompts::CHILD
            .contains("Escalate to your parent only native-control requests, missing credentials")
    );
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
                || lower.contains("exhaust compliant local recovery before reporting a blocker")
                || lower.contains(
                    "report a global block only when zero authorized work can move forward"
                ),
            "{id}"
        );
        assert!(
            text.contains("Write natural, plain human prose in documents, notes, comments, commit messages, and replies")
                || text.contains("Write plain, direct human prose in docs, notes, commit messages, and replies")
                || text.contains("plain, direct prose"),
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
    let agentic = "Drive directly to verified completion with zero ceremony or handoff round-trips: act on notifications immediately";
    let swarm = "As Master or supervisor, split disjoint outcomes into parallel lanes with one writer per file";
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

#[compio::test]
async fn primary_agent_effective_prompt_uses_native_delegation_outside_a_project() {
    let world = prompt_support::world().await;
    let text = prompt_support::effective_prompt(&world, "ses_other", "yangi").await;
    prompt_support::assert_swarm(&text);
    assert!(text.contains("Outside a Project, delegate disjoint work directly to subagents."));
    assert!(!text.contains("Project role:"));
}

const LINE: &str = "Make no mistakes. :)";
const BASE: &str = "Verify assumptions against live state, keep every unblocked lane moving at full speed, and ship complete root-cause solutions without over-engineering.";
const COORDINATOR_LINE: &str = "Keep every unblocked lane moving at maximum speed, kill ceremony, verify live evidence, and ship complete root-cause outcomes.";
const COORDINATOR: &str = "\nRouting:";
const NOTICE: &str = "Act on each notification immediately, verify the reported result against live state, and launch or finish the next unblocked step without delay.";
const LEAF_LINE: &str = "Finish every unblocked part of your assignment at top speed, fix root causes cleanly, and verify live results before returning.";
const LEAF: &str = "- Only for explicitly assigned local integration, inspect target changes with `git diff --name-only`, rebase linearly onto target head, and resolve conflicts and failing checks yourself. Execute consolidated checks → single commit → linear rebase → ff-only merge → safe non-force worktree removal in one continuous pass while preserving parent ownership and native approval boundaries.";
const GOD: &str = "As God, keep every unblocked lane moving at full speed, verify live evidence and the final diff, and accept only complete root-cause solutions.";
const GSD: &str = "As GSD, kill ceremony, stay on the fastest critical path, and verify live evidence before calling anything done.";
const ARCHITECH: &str = "As Architech, keep the design lean, verify every changed boundary fits the system cleanly, and reject both hacks and over-engineering.";
const YANGI: &str = "As Yangi, verify every result against live code and strip everything unnecessary before calling it done.";
const ZEUS: &str = "As Zeus, move fast from runtime evidence to a complete, verified root-cause solution with zero excuses.";
const OCCAM: &str =
    "As Occam, deliver the smallest complete root-cause change fast and prove it cleanly.";
const WITTGENSTEIN: &str = "As Wittgenstein, act silently, fix the root cause completely, and verify every affected check.";
const OMOIKANE: &str = "As Omoikane, make your boundary fit the surrounding system cleanly with a complete, simple, verified root-cause solution.";
const ADVISOR: &str = "As the parent's read-only advisor, verify every claim against available context, settle routine questions directly, resolve your own blockers, and never delegate.";
const STANDALONE: &str = "Own the complete written solution directly—deliver everything supported by the supplied context now and name only the exact missing input for any genuinely blocked part.";
const COMPACTION: &str = "You own the continuation memory: verify every required field and fact against the conversation before returning it.";
const TITLE: &str =
    "You own the label: check it against the length and wording rules above before you return it.";
const GOAL: &str = "You own the directive: verify it against the requested goal operation and output rules before returning it.";
const PREDICTION: &str = "You own the prediction: check it against the transcript and the length rules before you return it.";
const PROMPT: &str = "You own the prompt text: verify every fact and constraint against the supplied context before returning it.";
const SUMMARY: &str = "You own the description: check it against the resulting changes and the sentence limits before you return it.";
const JUDGMENT: &str = "You own the judgment: check the typed output against the supplied schema and the stated policy before you return it.";
const AUTO_ANSWER: &str = "Check that each answer resolves the specific question and is supported by the supplied context.";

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
            COORDINATOR_LINE,
            Within("god"),
        ),
        source(
            "leaf subagent",
            "prompts.rs::CHILD",
            prompts::CHILD,
            OwnAndVerify,
            LEAF_LINE,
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
            "auto",
            "prompts.rs::AUTO",
            prompts::AUTO,
            OwnAndVerify,
            AUTO_ANSWER,
            System("auto"),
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
        "auto",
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
        "split disjoint outcomes into parallel lanes",
        "Never stall the run on one pending dependency",
    ];
    let ownership = [
        "one writer per file",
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
