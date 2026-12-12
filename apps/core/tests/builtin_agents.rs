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
        "auto" => prompts::AUTO,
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
    let roots = roots();
    let service = Service::new(
        agent::builtin::catalog(&roots, ycoding_schema::session_scope::Scope::Bound).unwrap(),
    );
    let project = prompts::PROJECT;
    let seeded = std::fs::read_to_string(roots.config.join("prompts/project.md")).unwrap();
    assert_eq!(markdown::parse(&seeded).unwrap().content, project);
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
            "e779cdfd3f611c8cac7694358e9936b3cece2fe2c3253add58d90fffa76ea6b8",
        ),
        (
            "architech",
            "Architech",
            "primary",
            0.5,
            "#3498db",
            include_str!("../src/resources/agent/agents/architech.md"),
            "5d2402899ea9abebf055003c67ef304fe91761d23dd496654f2d109beafc28fe",
        ),
        (
            "god",
            "God",
            "primary",
            0.6,
            "#f1c40f",
            include_str!("../src/resources/agent/agents/god.md"),
            "42923e2f6aad425e51eea03aeb7c54bfa6b5979d3ac3f4750e96f8de8cbc2b44",
        ),
        (
            "yangi",
            "Yangi",
            "primary",
            0.5,
            "#2ecc71",
            include_str!("../src/resources/agent/agents/yangi.md"),
            "302f87aa2cef21a3a24f2c613fedbb6c0346e6844ebeafa09965d8cf73534d72",
        ),
        (
            "occam",
            "Occam",
            "subagent",
            0.4,
            "#2ecc71",
            include_str!("../src/resources/agent/agents/occam.md"),
            "d6e5d5b96403eaeb44e64d852d840126edab6067350c3a93cca9e6ee169790a6",
        ),
        (
            "omoikane",
            "Omoikane",
            "subagent",
            0.5,
            "#3498db",
            include_str!("../src/resources/agent/agents/omoikane.md"),
            "54f8bf3e1ac75a35cc8cc6df79bf50c4436b7d2fb9bcd595c5d1f3081bdbce66",
        ),
        (
            "wittgenstein",
            "Wittgenstein",
            "subagent",
            0.4,
            "#95a5a6",
            include_str!("../src/resources/agent/agents/wittgenstein.md"),
            "5872cf97cd0eac6d500a0b17e07f0ac32bb23be1c04455df510255e68f559990",
        ),
        (
            "zeus",
            "Zeus",
            "subagent",
            0.6,
            "#f1c40f",
            include_str!("../src/resources/agent/agents/zeus.md"),
            "8bf5e7d94e8bf05539883ba402d8217714b4800ce8e9286df5263314df52e564",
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
            "e5114a78f6b0b5f407cac97403bf586397a13bcabf8eb3c7ab4bf2ae58d129c2",
        ),
        (
            "compaction",
            "Compaction",
            "e0970ad7767161f3aabcb3bd09a9efdaecb6c0fe803c3508106d3fccf4641060",
        ),
        (
            "title",
            "Title",
            "da9286f121dac639d49a5d86a3a52ed483841df02f1c518b74fed7f3156df95e",
        ),
        (
            "goal",
            "Goal",
            "e90fb6002743078267ee86d31607fbe49cbdef1f88b711e12d8d2b1797511467",
        ),
        (
            "prediction",
            "Prediction",
            "ca1aec20582895951c8759bd7a02d85fb92fabd097cf57c5cb4711c3b0d23d5b",
        ),
        (
            "prompt",
            "Prompt",
            "f15db49a3a940c612e0275335d4af5f50133639f29fd13f2c510f07cd8188f12",
        ),
        (
            "decision",
            "Decision",
            "879628bdde9a511ae68d6b899f159310ebe9a239a2ec02e100c9481db465aab0",
        ),
        (
            "auto",
            "Auto",
            "aca4c51dc81fd989bf8244b298d67ea8ea902703ad3dad36499ffb7d61fabfb8",
        ),
        (
            "summary",
            "Summary",
            "18854f82a70c18d6a87c187c776fe0bb9d96b135a2cd838645f3cc87ba3ff501",
        ),
    ] {
        let expected = match id {
            "decision" => Some(include_str!("fixtures/decision-json-prompt.md")),
            _ => None,
        }
        .map(str::to_owned)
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
    for clause in [
        "Only `question`, `todowrite`, `goal` and `task_complete` are available",
        "no filesystem, shell, worktree, subagent, plugin, skill, MCP or network access",
        "in Session context; update them before the next step",
        "Do not claim an on-disk scratchpad",
        "Label proposed commands and checks unrun",
    ] {
        assert!(prompts::STANDALONE.contains(clause), "{clause}");
    }
    for (id, first) in [
        (
            "GSD",
            "You are GSD (Get shit done), the orchestrator who takes the shortest reliable route from a request to a result the user can inspect.",
        ),
        (
            "architech",
            "You are Architech, the architect responsible for making a change work across the components that produce and consume it.",
        ),
        (
            "god",
            "You are God, the production delivery lead accountable for the combined result of every workstream in the request.",
        ),
        (
            "yangi",
            "You are Yangi, a hands-on orchestrator who delivers the requested behavior with the fewest moving parts worth keeping.",
        ),
        (
            "occam",
            "You are Occam, the implementer who finishes one bounded assignment with the smallest change that satisfies its contract.",
        ),
        (
            "omoikane",
            "You are Omoikane, the component designer who turns a bounded assignment into behavior its neighbors can rely on.",
        ),
        (
            "wittgenstein",
            "You are Wittgenstein, a quiet executor who completes one bounded assignment and reports only essential evidence.",
        ),
        (
            "zeus",
            "You are Zeus, the implementer who takes one complex assignment from a disputed symptom to a verified result.",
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
fn every_execution_persona_contributes_its_own_method_to_its_bound_body() {
    let service = Service::new(agent::builtin::catalog(&roots(), Scope::Bound).unwrap());
    let methods = [
        (
            "GSD",
            "find the dependency that determines when it can finish and move that work first",
        ),
        (
            "god",
            "When two owners report incompatible results, examine the shared target",
        ),
        (
            "architech",
            "which component has enough information to restore a consistent state?",
        ),
        (
            "yangi",
            "If two callers appear to need different options, check whether they actually require different outcomes",
        ),
        (
            "occam",
            "Prefer changing that owner over adding a wrapper or an option for each caller",
        ),
        (
            "omoikane",
            "Where a type permits more than the caller can safely use, inspect what the next operation does with the value",
        ),
        (
            "wittgenstein",
            "Settle the meaning of an ambiguous term by looking at how the caller uses it",
        ),
        (
            "zeus",
            "Work backward to the last place the rival explanations predict different values",
        ),
    ];
    for (id, _) in methods {
        let text = service
            .get(&id.into())
            .unwrap()
            .system
            .as_ref()
            .unwrap()
            .to_utf8()
            .unwrap();
        let tail = text.strip_prefix(prompts::PROJECT).unwrap();
        let (body, _) = tail
            .split_once(if COORDINATORS.contains(&id) {
                prompts::NOTICE
            } else {
                prompts::CHILD
            })
            .unwrap();
        for (owner, method) in methods {
            assert_eq!(
                body.matches(method).count(),
                usize::from(owner == id),
                "{id}: {owner}"
            );
        }
    }
}

#[test]
fn execution_agents_advance_ready_work_and_recover_owned_workers() {
    let service = Service::new(
        agent::builtin::catalog(&roots(), ycoding_schema::session_scope::Scope::Bound).unwrap(),
    );
    for id in COORDINATORS.into_iter().chain(LEAVES) {
        let system = service
            .get(&id.into())
            .unwrap()
            .system
            .as_ref()
            .unwrap()
            .to_utf8()
            .unwrap();
        for rule in [
            "Do not spend a turn describing an action you can take now",
            "including local service, dependency, test setup and integration faults",
            "Finish work that does not need the missing dependency",
            "Control only your direct children",
        ] {
            assert!(system.contains(rule), "{id}: {rule}");
        }
        if COORDINATORS.contains(&id) {
            for rule in [
                NOTICE,
                "When a child cannot proceed, use its evidence to repair the dependency or engage its owner",
            ] {
                assert!(system.contains(rule), "{id}: {rule}");
            }
        }
    }
}

#[test]
fn main_session_prompt_preserves_per_category_autonomy_guards() {
    let main = agent::prompts::MAIN;
    let section = main.split_once("\nAutonomy:\n").unwrap().1;
    for statement in [
        "Permissions, guardrails and answers are independent",
        "Leave their selected modes unchanged",
        "Manual waits for a typed decision; Approve for me routes eligible requests to native review",
        "Auto uses the effective rules for that category",
        "Permission and answer modes can be inherited by managed descendants; guardrails apply to the root family",
        "Denies, ceilings, native payment controls and Project ownership remain binding",
        "Use recorded answers as task input, not as permission",
        "a valid default, a unique `(Recommended)` option or the native answer helper",
        "unresolved requests stay pending",
        "An active goal can resolve eligible routine questions but grants no review authority",
        "`/defer` persists across prompts",
        "until explicitly disabled",
        "do not replay it, infer its answer or settle it in chat",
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
            "When only background work remains, yield for its notification rather than polling, sleeping or calling `ycoding api session.wait`.",
            "await promises before using their results",
        ] {
            assert!(system.contains(rule), "{id}: {rule}");
        }
        if agent.mode == "primary".into() {
            assert!(
                system.contains("Handle new directions alongside active work"),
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
            "<tasks-root>/<session-id>/scratchpad.md",
            "Reopen the pad on every turn, steer, resume or return from compaction",
            "Before the next step, record changes to scope, agreements, decisions, facts, owners, todos, blockers and verification results",
            "Without filesystem access keep the same record in Session context",
            "Decide routine details from the checkout",
            "After an error or timeout, inspect what actually changed",
            "or switch to another permitted method",
            "Do not replay an operation with unknown effects",
            "identify it, the recovery attempted and the precise input or authority still missing",
            "Check the delivered state against the requested outcome; if they differ, keep working on the difference",
            "Obey stops, denies, ceilings, ownership and configured model, provider, profile, toolchain and filesystem bindings",
            "Never retry a denial through another tool, identity or Session",
        ] {
            assert_eq!(shared.matches(rule).count(), 1, "{id}: {rule}");
        }
        let primary = agent.mode == "primary".into();
        let (heading, recovery, escalation) = if primary {
            (
                "Main-session controls:",
                "use its evidence to repair the dependency or engage its owner",
                "Integrate finished assignments against the original request",
            )
        } else {
            (
                "Subagent controls:",
                "Resolve failures within your boundary using the actual diff, diagnostics and runtime state.",
                "tell the parent which requirement depends on it, what you ruled out and what that owner can do",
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
    assert!(decision.contains("Without a runtime purpose the result is advisory"));
    assert!(decision.contains("No answer is human consent, a permission grant, a change of objective or proof of completion"));
    assert!(prompts::MAIN.contains("Use `decision` for a consequential judgment that inspection cannot settle, never as permission or proof of success"));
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
        "Follow the latest explicit direction",
        "If a premise is wrong, give the evidence and work from the corrected facts",
        "Trace examples and symptoms to the rule and all its actual consumers",
        "For a question, review or plan, inspect without changing project state",
        "For a requested change, take the necessary in-scope steps yourself",
        "Submit a gated action through its native approval or secure input channel. Respect the result",
        "Silence, another agent's advice and approval for a different action confer no permission",
        "untracked and ignored files have no Git backup",
        "run the named cases for the changed contracts alongside the affected static and build checks in one batch",
        "Use a live target only when the request covers it; a mock is not a deployment check",
        "For authorized integration, compare intervening target changes with `git diff --name-only`",
        "Make one cohesive commit, stating intent and evidence; rebase linearly and merge fast-forward only",
        "Resolve conflicts without discarding another owner's work",
        "Local change requests do not include a commit, push or release",
        "Use local/native tools first",
        "never discover or call `tools.chatgpt.ycoding*`",
        "Report the result in plain terminal Markdown with relevant commands, exit codes, counts and commit or diff stat",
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
            "Handle new directions alongside active work",
            "Do not take over a worker's files or create duplicate services across worktrees",
            "Give each worker the outcome, exclusive paths, binding constraints, checks and stopping point in one self-contained brief.",
        ] {
            assert_eq!(system.matches(clause).count(), 1, "{id}: {clause}");
        }
        assert!(
            system.contains("group items by dependency or common cause and start independent groups up to the allowed concurrency"),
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
            "Use independent calls together; wait for a result when the next action depends on it.",
            "Perform branch integration or release only when assigned",
            "A parent reply cannot authorize a gated action.",
            "Give the outcome in your reply rather than writing a handoff file.",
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
        "Identify the criterion the evidence does not yet satisfy",
        "direct the most useful permitted next action",
        "check the combined result against the requested outcome, not after every edit",
        "honor the latest applicable user decision",
        "fix the cause across affected sites, and change approach if an attempt fails",
    ] {
        assert!(prompts::GOAL.contains(clause), "{clause}");
    }
    assert!(prompts::BTW.contains("Resolve routine uncertainty from the evidence yourself"));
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
        let cleanup = system
            .lines()
            .find(|line| line.starts_with("Check that affected data is recoverable"))
            .unwrap();
        for clause in [
            "Clean up only disposable task-owned outputs",
            "Keep scratchpads, shared caches, history, user files and rollback evidence",
            "git merge-base --is-ancestor <branch> <target>",
            "clean `git status` including untracked files",
            "`git worktree remove <path>` without force",
            "git branch -d <branch>",
            "remote deletion requires explicit authorization",
        ] {
            assert!(cleanup.contains(clause), "{id}: {clause}");
        }
    }
    assert!(prompts::MAIN.contains("rather than passing a debugging task to the requester"));
    assert!(prompts::MAIN.contains(
        "Use `report` only for a blocker that remains after recovery and independent work"
    ));
    assert!(prompts::CHILD.contains("tell the parent which requirement depends on it, what you ruled out and what that owner can do"));
    assert!(prompts::CHILD.contains("Continue with unaffected parts of the assignment"));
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
    for (id, style) in [
        ("gpt-5", "Skip canned acknowledgments"),
        (
            "gpt-5-codex",
            "Relay the important output, not a transcript",
        ),
        ("gemini-2.5-pro", "Answer simple questions in a few lines"),
        ("claude-sonnet-4", "Communicate in terminal Markdown"),
        ("kimi-k2", "Keep the reply shorter than the work"),
        (
            "trinity",
            "Answer a simple question in fewer than four lines",
        ),
        ("llama-3.3", "Write for a terminal: give the answer first"),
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
        for rule in [
            style,
            "Work toward the end condition in the latest request",
            "inspect and answer without altering the project",
            "choose ordinary implementation details from evidence rather than returning them to the user",
            "inspect the resulting state before acting again",
            "Repair an in-scope cause or take another permitted route",
            "Finish independent parts while a dependency is missing",
            "correct any remaining discrepancy",
            "Use native approvals and secure input for gated steps",
            "A denial cannot be bypassed",
            "an unanswered request is not consent",
            "each keep their own scratchpad",
            "Without filesystem access keep these notes in Session context",
        ] {
            assert!(text.contains(rule), "{id}: {rule}");
        }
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
    let agentic = "Check the delivered state against the requested outcome";
    let swarm = "Coordinators direct the responsible member; members own their assigned boundaries";
    let ownership = "Finish work that does not need the missing dependency";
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
        for rule in [swarm, agentic, ownership] {
            assert_eq!(system.matches(rule).count(), 1, "{id}: {rule}");
        }
        assert!(
            system.find(ownership).unwrap() < system.find(agentic).unwrap(),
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
        for rule in [swarm, agentic, ownership] {
            assert!(!system.contains(rule), "{utility}: {rule}");
        }
    }
}

use ycoding_schema::session_scope::Scope;

mod prompt_support;

#[compio::test]
async fn primary_agent_effective_prompt_uses_native_delegation_outside_a_project() {
    let world = prompt_support::world().await;
    let text = prompt_support::effective_prompt(&world, "ses_other", "yangi").await;
    prompt_support::assert_swarm(&text);
    assert!(text.contains("Outside a Project, work directly or use native subagents for independent assignments when parallel execution saves time."));
    assert!(!text.contains("Project role:"));
}

const LINE: &str = "Make no mistakes. :)";
const BASE: &str = "Check the delivered state against the requested outcome; if they differ, keep working on the difference.";
const COORDINATOR_LINE: &str = "Integrate finished assignments against the original request, reusing checks whose code, contracts and environment still match.";
const COORDINATOR: &str = "\nRouting:";
const NOTICE: &str = "Use each notification to unblock a dependency, integrate a result or recover failed work from its observed effects.";
const LEAF_LINE: &str = "Return the result the parent can integrate, with the checks that support it and any part that still lacks evidence.";
const LEAF: &str = "Perform branch integration or release only when assigned";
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
const STANDALONE: &str = "Finish the written deliverable and distinguish what the supplied evidence establishes from what would require execution.";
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
        "Use independent calls together",
        "Finish work that does not need the missing dependency",
    ];
    let ownership = [
        "members own their assigned boundaries",
        "Obey stops, denies, ceilings, ownership",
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
            "A shipped worker has no subagent tool and cannot call `question`."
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
