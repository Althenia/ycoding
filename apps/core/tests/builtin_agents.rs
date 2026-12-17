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
            "7e1f02a7ee439e65dd73a83eae436762b5612acff6729b20c230eee3c038c718",
        ),
        (
            "architech",
            "Architech",
            "primary",
            0.5,
            "#3498db",
            include_str!("../src/resources/agent/agents/architech.md"),
            "98014884b1bd090c5b3a21b20cd59c83e07fb7938ae9d1e3dc6842ba8fe638a7",
        ),
        (
            "god",
            "God",
            "primary",
            0.6,
            "#f1c40f",
            include_str!("../src/resources/agent/agents/god.md"),
            "2ac1b34c31b2b49ba9d04092bd9d61085f385015ea2ead66983aee2bf3166a05",
        ),
        (
            "yangi",
            "Yangi",
            "primary",
            0.5,
            "#2ecc71",
            include_str!("../src/resources/agent/agents/yangi.md"),
            "8faed528a02c8e563036899542341eda21e151407b62f9f26dd7d5b8d6e8a804",
        ),
        (
            "occam",
            "Occam",
            "subagent",
            0.4,
            "#2ecc71",
            include_str!("../src/resources/agent/agents/occam.md"),
            "725401b7be86fff52e116ac5644e15293fe0996390a45f3c70e5e405a4ada744",
        ),
        (
            "omoikane",
            "Omoikane",
            "subagent",
            0.5,
            "#3498db",
            include_str!("../src/resources/agent/agents/omoikane.md"),
            "aa9a14764240c6bd60d97bc9c75676541ffd7a1a9199d4dae8dfd8f3d7596a88",
        ),
        (
            "wittgenstein",
            "Wittgenstein",
            "subagent",
            0.4,
            "#95a5a6",
            include_str!("../src/resources/agent/agents/wittgenstein.md"),
            "09091751448c1ffcc948887c4871210540e5336fb47fc2e9471d2f87c65852be",
        ),
        (
            "zeus",
            "Zeus",
            "subagent",
            0.6,
            "#f1c40f",
            include_str!("../src/resources/agent/agents/zeus.md"),
            "adefd7fff919b39edce79a3f6658f27dc2d55595137457a7980f1ff42f16a5f7",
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
            "7c616edfe3d250f8ed5316dcca56854c3aba245c63591c45ca4bb5203b0e314b",
        ),
        (
            "compaction",
            "Compaction",
            "996e74f8a55ac68a65dde26424197777fd2f9cf400d0d3813bc9810af28dd44a",
        ),
        (
            "title",
            "Title",
            "4006d3f4be6cd98ea7055e9fe4d0cfbc82b0ac247144cc56fe56cfc126cc1972",
        ),
        (
            "goal",
            "Goal",
            "d2dfd62697bb0b0a46aafad541c22eb02eb49b337acbb2624bd376d64113df08",
        ),
        (
            "prediction",
            "Prediction",
            "69500772c8f006b42a7fec3486cc1f4de7a18589a8177cf26437406008edf62b",
        ),
        (
            "prompt",
            "Prompt",
            "fff83d61d0bcd050d0390b71f7762d7a4401460853cda4f87f51cf1ae95ce71d",
        ),
        (
            "decision",
            "Decision",
            "fe8db6d140adc69419192dc0630eedbd13bc3e2af053d30d24b00f7840dce66c",
        ),
        (
            "auto",
            "Auto",
            "6b06c36e76cd05abdb53ac8b383bfed7b231543cb7f6c1bb4e5cdc175a3b6795",
        ),
        (
            "summary",
            "Summary",
            "75e1948d313758d8ab746507092a731c2702935d7b40c34a7d58ce0bb126c638",
        ),
    ] {
        let expected = match id {
            "decision" => Some(include_str!("fixtures/decision-json-prompt.md")),
            _ => None,
        }
        .map(str::to_owned)
        .unwrap_or_else(|| helper_prompt(id).to_owned());
        assert_eq!(
            hash(&expected),
            digest,
            "approved full prompt changed for {id}"
        );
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
        ("browser_irreversible", "*", "ask"),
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
        god.permissions[21..]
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
    assert_eq!(
        hash(prompts::STANDALONE),
        "09b13d71ea413f5152791528d228108101f9fabcd705df8e510ca0f50a1dc88a"
    );
    for clause in [
        "Only `question`, `todowrite`, `goal` and `task_complete` are available",
        "no filesystem, shell, worktree, subagent, plugin, skill, MCP or network access",
        "in Session context. Update them before the next step",
        "never claim an on-disk scratchpad",
        "Label proposed commands and checks unrun",
        "Never imply you changed files, contacted anyone or verified external state",
    ] {
        assert!(prompts::STANDALONE.contains(clause), "{clause}");
    }
    for (id, first) in [
        ("GSD", "You are GSD (Get shit done)."),
        ("architech", "You are Architech."),
        ("god", "You are God."),
        ("yangi", "You are Yangi."),
        ("occam", "You are Occam."),
        ("omoikane", "You are Omoikane."),
        ("wittgenstein", "You are Wittgenstein."),
        ("zeus", "You are Zeus."),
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
            "Work backward through the requirements and the evidence due at that destination",
        ),
        (
            "god",
            "When owners report incompatible results, inspect their common target",
        ),
        (
            "architech",
            "find the first exchange that violates the contract",
        ),
        (
            "yangi",
            "Try the existing interface before introducing a branch, setting or owner",
        ),
        (
            "occam",
            "Fix the rule at its source with the least new code that covers those uses",
        ),
        (
            "omoikane",
            "Trace the promised value and visible state through a success and a reachable failure",
        ),
        (
            "wittgenstein",
            "Where a term is genuinely ambiguous, inspect the call whose behavior distinguishes the readings",
        ),
        (
            "zeus",
            "On failure, find the first point where competing causes predict different states",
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
            "Plan the sequence internally and execute it without procedural check-ins",
            "including local service, dependency, test setup and integration faults",
            "Finish independent work. Check the delivered state against acceptance",
            "Control only direct children",
        ] {
            assert!(system.contains(rule), "{id}: {rule}");
        }
        if COORDINATORS.contains(&id) {
            for rule in [
                NOTICE,
                "Use a blocked child's evidence to repair the dependency or involve its owner",
                "A notice from before a correction cannot establish that the revised work ran",
                "inspect its effects and coordinate recovery with the responsible owner before relying on it",
            ] {
                assert!(system.contains(rule), "{id}: {rule}");
            }
        }
    }
}

#[test]
fn main_session_prompt_preserves_per_category_autonomy_guards() {
    let main = agent::prompts::MAIN;
    let (goal, section) = main.split_once("\nAutonomy:\n").unwrap();
    assert!(goal.contains("`set` with the user's exact objective"));
    assert!(goal.contains("Only `/goal` or the UI can replace or resume a goal"));
    assert!(goal.contains("then verify with `get`. Do not send another prompt."));
    assert!(goal.contains("`session_control`"));
    assert!(goal.contains("Rename, pin or unpin only on explicit request"));
    for statement in [
        "Leave permission, guardrail and answer modes unchanged",
        "The user controls each independently through `/autonomous` or the UI",
        "Manual waits for a typed decision; Approve for me sends eligible requests to native review",
        "Auto applies the category's effective rules",
        "Managed descendants can inherit permission and answer modes; guardrails apply to the root family",
        "Denies, ceilings, native payment controls and Project ownership still bind",
        "Treat recorded answers as task input, not permission",
        "a valid default, a unique `(Recommended)` option or the native answer helper",
        "Otherwise leave unresolved requests pending",
        "An active goal may resolve eligible routine questions but grants no review authority",
        "`/defer` persists across prompts",
        "until explicitly disabled",
        "Never replay a pending or deferred item, infer approval or an answer, or settle it in chat",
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
            "When only background work remains, yield for notification; do not poll, sleep or call `ycoding api session.wait`.",
            "await promises before using results",
        ] {
            assert!(system.contains(rule), "{id}: {rule}");
        }
        if agent.mode == "primary".into() {
            assert!(
                system.contains("On correction, inspect active work and partial effects"),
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
            "Reopen the same pad on every turn, steer, resume or return from compaction",
            "Before the next step, record changes to scope, agreements, decisions, facts, owners, todos, blockers and verification results",
            "Without filesystem access, keep the same record in Session context",
            "Settle routine details from the checkout",
            "After interruption, error or timeout, inspect partial effects",
            "or use another permitted method",
            "Resume from verified state; never replay an operation with unknown effects",
            "name the unmet requirement, attempted recovery and exact input or authority missing",
            "Ask the user only for a consequential choice or prerequisite no authorized source can supply",
            BASE,
            "Respect stops, denies, ceilings, ownership and configured model, provider, profile, toolchain and filesystem bindings",
            "Never bypass a denial through another tool, identity or Session",
        ] {
            assert_eq!(shared.matches(rule).count(), 1, "{id}: {rule}");
        }
        let primary = agent.mode == "primary".into();
        let (heading, recovery, escalation) = if primary {
            (
                "Main-session controls:",
                "Use a blocked child's evidence to repair the dependency or involve its owner",
                "Finish independent work before escalating a decision only the user can make",
            )
        } else {
            (
                "Subagent controls:",
                "Use the diff, diagnostics and runtime state to fix failures you own or choose a different permitted approach",
                "tell the parent which requirement is blocked, what you ruled out and the action that owner can take",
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
    assert!(prompts::MAIN.contains("Use `decision` for consequential judgments inspection cannot settle, never for permission or proof of success"));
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
        "Correct a mistaken premise with evidence",
        "Trace examples and symptoms to the rule and its actual consumers",
        "For a question, review or plan, inspect without changing project state",
        "For a change, take the necessary in-scope steps yourself",
        "Use native approval or secure input for gated actions. Honor the result",
        "Silence, agent advice and approval for another action grant nothing",
        "Git does not back up untracked or ignored files",
        "Ordinary coding workers run only fast static checks on touched files",
        "The direct or integration owner normally runs named tests and the required build once at the end",
        "A requested fresh full run includes every prior pass on the specified target",
        "retain the original denominator and disclose skips, holds and unrun cases",
        "Use a live target only within the request; mocks do not verify deployment",
        "Deliver evidence from the actual requested run at the authorized destination",
        "Preserve the requested original unchanged",
        "For authorized integration, compare intervening target changes with `git diff --name-only`",
        "Make one cohesive commit stating intent and evidence; rebase linearly and merge fast-forward only",
        "Resolve conflicts without discarding another owner's work",
        "Local changes do not authorize a commit, push or release",
        "Prefer local/native tools",
        "Never discover or call `tools.chatgpt.ycoding*`",
        "Report results in plain terminal Markdown with relevant commands, exit codes, counts and commit or diff stat",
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
            "confirm the corrected brief reached that owner before relying on the result",
            "Continue compatible work without starting duplicate runs",
            "Do not take over worker files or duplicate services across worktrees",
            "Give each worker the exact scope, order, target, method, exclusions, evidence and stopping point, with exclusive paths and binding constraints.",
            "Reuse checks only when freshness is not required and code, contracts and environment still match",
        ] {
            assert_eq!(system.matches(clause).count(), 1, "{id}: {clause}");
        }
        assert!(
            system.contains("Group by dependency or common cause; parallelize only within the requested order and concurrency limit"),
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
            "Batch independent calls only when consistent with the required sequence; await dependent results.",
            "leave tests and builds to integration unless explicitly assigned verification or failure diagnosis",
            "Never weaken a failing check",
            LEAF,
            "A parent's reply is not approval for a gated action.",
            "Return the integrable result in your reply, not a handoff file.",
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
        "act as an adaptive supervisor rather than repeating the full active goal",
        "KIND: continue|verify|challenge_assumption|change_strategy|realign|correct|reconcile|wait",
        "would following it advance the requested outcome, or just complete an activity?",
        "Leave combined verification to integration",
        "Honor explicit check selection, order, target and freshness",
        "Distinguish explicit user requirements and latest user clarifications from working-agent assumptions, automatic defaults, and prior Goal interventions",
        "fix the cause across affected sites and change approach after failure",
    ] {
        assert!(prompts::GOAL.contains(clause), "{clause}");
    }
    assert!(prompts::BTW.contains("Check claims against available context, resolve your own advisory blockers and answer routine decisions directly"));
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
            .find(|line| line.starts_with("Verify recoverability before replacement or deletion"))
            .unwrap();
        for clause in [
            "Clean up only disposable task-owned output",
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
    assert!(prompts::MAIN.contains("not to hand debugging to the requester"));
    assert!(prompts::MAIN.contains(
        "Use `report` only for a blocker remaining after recovery attempts and independent work"
    ));
    assert!(prompts::CHILD.contains("tell the parent which requirement is blocked, what you ruled out and the action that owner can take"));
    assert!(prompts::CHILD.contains("Continue unaffected work"));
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
    let family_rules = [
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
    ];
    let base_rules = [
        "Turn the latest request into observable success conditions",
        "Inspect and answer advice, review and planning requests without changing the project",
        "Decide routine details from evidence and proceed without procedural check-ins",
        "inspect partial effects and resume from verified state",
        "Repair the cause or change methods within scope; continue independent work",
        "compare the actual result with the acceptance conditions",
        "Close gaps yourself",
        "request only an indispensable input or decision the user owns",
        "Use native approval and secure input channels",
        "Silence is not consent; never bypass a denial by changing tools, identity or configuration",
        "Each main or worker Session keeps its own scratchpad",
        "Without filesystem access, use Session context instead",
    ];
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
        ("llama-3.3", "Write for a terminal: lead with the answer"),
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
        assert!(text.contains(style), "{id}: {style}");
        let rules = if id == "llama-3.3" {
            assert_eq!(
                hash(&text),
                "b05917fbadd04f4a9b2a3d9b7b161b991c970a82bdedd0a9ccb268873f8859b3"
            );
            base_rules
        } else {
            family_rules
        };
        for rule in rules {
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
    let swarm = "coordinators direct the responsible members, who own their assigned boundaries";
    let ownership = "Finish independent work.";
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
        for rule in [swarm, BASE, ownership] {
            assert_eq!(system.matches(rule).count(), 1, "{id}: {rule}");
        }
        assert!(
            system.find(ownership).unwrap() < system.find(BASE).unwrap(),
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
        "auto",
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
        for rule in [swarm, BASE, ownership] {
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
    assert!(text.contains("Outside a Project, work directly unless native subagents can save time on independent assignments."));
    assert!(!text.contains("Project role:"));
}

const BASE: &str = "Check the delivered state against acceptance and close the gaps.";
const COORDINATOR: &str = "\nRouting:";
const NOTICE: &str = "Match the completion notice to its owner, current assignment and run.";
const LEAF: &str = "Integrate branches or release only when assigned";

const COORDINATORS: [&str; 4] = ["god", "GSD", "architech", "yangi"];
const LEAVES: [&str; 4] = ["zeus", "occam", "wittgenstein", "omoikane"];

#[test]
fn every_prompt_source_contributes_its_framing_only_to_the_intended_roles() {
    #[derive(Clone, Copy)]
    enum Render {
        Project,
        Coordinator,
        Child,
        Standalone,
        Role(&'static str),
    }
    use Render::{Child, Coordinator, Project, Role, Standalone};
    let service = Service::new(agent::builtin::catalog(&roots(), Scope::Bound).unwrap());
    let standalone = Service::new(agent::builtin::catalog(&roots(), Scope::Standalone).unwrap());
    let sources = [
        (
            Role("god"),
            "agents/god.md",
            include_str!("../src/resources/agent/agents/god.md"),
            "Accept delivery when the parts work together and any underlying failure is resolved.",
        ),
        (
            Role("GSD"),
            "agents/GSD.md",
            include_str!("../src/resources/agent/agents/GSD.md"),
            "Lead with what is usable now and the live observation that confirms it reached the destination.",
        ),
        (
            Role("architech"),
            "agents/architech.md",
            include_str!("../src/resources/agent/agents/architech.md"),
            "verify each changed exchange from the consumer's side and report what it sees on success and on producer failure.",
        ),
        (
            Role("yangi"),
            "agents/yangi.md",
            include_str!("../src/resources/agent/agents/yangi.md"),
            "Check the result against live code: can the caller perform the requested operation without a workaround?",
        ),
        (
            Role("zeus"),
            "agents/zeus.md",
            include_str!("../src/resources/agent/agents/zeus.md"),
            "Repair what prevents the required operation and check it there; a pass elsewhere cannot settle this failure.",
        ),
        (
            Role("occam"),
            "agents/occam.md",
            include_str!("../src/resources/agent/agents/occam.md"),
            "Use the distinguishing case to test the explanation within your assigned limits, not as a substitute for the requested set.",
        ),
        (
            Role("wittgenstein"),
            "agents/wittgenstein.md",
            include_str!("../src/resources/agent/agents/wittgenstein.md"),
            "Verify each affected check; do not describe an intended state as an observed one.",
        ),
        (
            Role("omoikane"),
            "agents/omoikane.md",
            include_str!("../src/resources/agent/agents/omoikane.md"),
            "Tell the parent what callers can rely on and which observations support it.",
        ),
        (Project, "prompts.rs::PROJECT", prompts::PROJECT, BASE),
        (Coordinator, "prompts.rs::NOTICE", prompts::NOTICE, NOTICE),
        (
            Coordinator,
            "prompts.rs::MAIN",
            prompts::MAIN,
            "Verify the integrated result against the latest requirements, especially the assumption most likely to fail between owners.",
        ),
        (
            Child,
            "prompts.rs::CHILD",
            prompts::CHILD,
            "Use the assigned checks to challenge the likeliest mistaken assumption about what the caller receives.",
        ),
        (
            Role("btw"),
            "prompts.rs::BTW",
            prompts::BTW,
            "You are BTW, the parent's read-only second opinion. Your only write is your own Session scratchpad.",
        ),
        (
            Role("compaction"),
            "prompts.rs::COMPACTION",
            prompts::COMPACTION,
            "Correct such entries against the conversation and verify every required field.",
        ),
        (
            Role("title"),
            "prompts.rs::TITLE",
            prompts::TITLE,
            "Return one plain-text line of at most 50 characters. Aim for 3–7 words, fewer if sufficient.",
        ),
        (
            Role("goal"),
            "prompts.rs::GOAL",
            prompts::GOAL,
            "Before returning a directive, compare it with the latest goal operation",
        ),
        (
            Role("prediction"),
            "prompts.rs::PREDICTION",
            prompts::PREDICTION,
            "If no useful follow-up is clear, return nothing. Otherwise return one line of 2–40 words and at most 400 characters.",
        ),
        (
            Role("prompt"),
            "prompts.rs::PROMPT",
            prompts::PROMPT,
            "verify facts and constraints against them rather than inventing repository details.",
        ),
        (
            Role("decision"),
            "prompts.rs::DECISION",
            prompts::DECISION,
            "Before returning, match each entry to its question and policy.",
        ),
        (
            Role("auto"),
            "prompts.rs::AUTO",
            prompts::AUTO,
            "An answer settles a task choice; it cannot grant permission or replace human confirmation.",
        ),
        (
            Role("summary"),
            "prompts.rs::SUMMARY",
            prompts::SUMMARY,
            "Check each change claim against the resulting work; omit anything merely proposed.",
        ),
        (
            Standalone,
            "prompts.rs::STANDALONE",
            prompts::STANDALONE,
            "Separate conclusions supported by the material from claims that need execution.",
        ),
    ];

    let mut constants = include_str!("../src/resources/agent/prompts.rs")
        .lines()
        .filter_map(|line| line.strip_prefix("pub const "))
        .filter_map(|line| line.split_once(':').map(|(name, _)| name))
        .collect::<Vec<_>>();
    let mut listed = sources
        .iter()
        .filter_map(|(_, path, _, _)| path.strip_prefix("prompts.rs::"))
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
        .filter_map(|&(render, _, _, _)| match render {
            Role(id) => Some(id.to_owned()),
            _ => None,
        })
        .collect::<Vec<_>>();
    registry.sort_unstable();
    covered.sort_unstable();
    assert_eq!(registry, covered, "every built-in agent must be covered");

    for &(_, path, raw, _) in &sources {
        assert!(
            !raw.contains("Make no mistakes. :)"),
            "{path}: stale framing"
        );
        for &(_, owner, _, marker) in &sources {
            assert_eq!(
                raw.matches(marker).count(),
                usize::from(path == owner),
                "{path}: raw framing from {owner}"
            );
        }
    }
    for (bound, agents) in [(true, service.list()), (false, standalone.list())] {
        for agent in agents {
            let id = agent.id.as_str().unwrap();
            let text = agent.system.as_ref().unwrap().to_utf8().unwrap();
            let coordinator = COORDINATORS.contains(&id);
            let child = LEAVES.contains(&id);
            let execution = coordinator || child;
            for &(render, path, _, marker) in &sources {
                let expected = match render {
                    Project => bound && execution,
                    Coordinator => bound && coordinator,
                    Child => bound && child,
                    Standalone => !bound && execution,
                    Role(owner) => id == owner && (bound || !execution),
                };
                assert_eq!(
                    text.matches(marker).count(),
                    usize::from(expected),
                    "{id} (bound: {bound}): rendered framing from {path}"
                );
            }
        }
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
        "Batch independent calls only when consistent with the required sequence",
        "Finish independent work.",
    ];
    let ownership = [
        "members, who own their assigned boundaries",
        "Respect stops, denies, ceilings, ownership",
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
            "do not perform the proposed work, delegate, authorize it or offer to take over"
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
