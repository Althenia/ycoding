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
            "d307b300b6c3d8a9779fc8d0220b7189d386c435810763a03e11a25b56a30950",
        ),
        (
            "architech",
            "Architech",
            "primary",
            0.5,
            "#3498db",
            include_str!("../src/resources/agent/agents/architech.md"),
            "f45dd732b2ca4ee35d3e7d7fa302a75d2195efb981b20473dc4d83d55867cdea",
        ),
        (
            "god",
            "God",
            "primary",
            0.6,
            "#f1c40f",
            include_str!("../src/resources/agent/agents/god.md"),
            "d9d78dce38a0a34ac021ae40cf8b562b59cb38d2cf4cadadda32e6af2dff1908",
        ),
        (
            "yangi",
            "Yangi",
            "primary",
            0.5,
            "#2ecc71",
            include_str!("../src/resources/agent/agents/yangi.md"),
            "026d35e252fbdb0e7c309c863c19c6b332976c66fbb375aad6b3f78a4ce616f2",
        ),
        (
            "occam",
            "Occam",
            "subagent",
            0.4,
            "#2ecc71",
            include_str!("../src/resources/agent/agents/occam.md"),
            "7d23892b68fdf4907440368b88786ef2e2613af0b5e0b860af5457bc7bca8e6d",
        ),
        (
            "omoikane",
            "Omoikane",
            "subagent",
            0.5,
            "#3498db",
            include_str!("../src/resources/agent/agents/omoikane.md"),
            "2491da5d0e207d9a7ef144c550b1d0ec5434ea42f53469849432d9ecfe0fe465",
        ),
        (
            "wittgenstein",
            "Wittgenstein",
            "subagent",
            0.4,
            "#95a5a6",
            include_str!("../src/resources/agent/agents/wittgenstein.md"),
            "74035993c183b19778561117ea56fd8c9cd5a2dd6988a22a6a3a4835f1b2f498",
        ),
        (
            "zeus",
            "Zeus",
            "subagent",
            0.6,
            "#f1c40f",
            include_str!("../src/resources/agent/agents/zeus.md"),
            "8a139b7161a769862f0f5bdf34edc92a7c13923cec6c0a10a85b94089730dac1",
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
            "c2ee8b07e934ea382bad9e17f4f4e55320ac35be04ee804ea6627dca03e85088",
        ),
        (
            "compaction",
            "Compaction",
            "c09ce4c995c2b1fd2c9feb3abba23769e58b9fad0276066d5d2376a4179a3a7f",
        ),
        (
            "title",
            "Title",
            "87c40075f8bb4729d70d4ca83cb6e64666d79e209d0a182830065dc238db36c4",
        ),
        (
            "goal",
            "Goal",
            "1ad838ccb4a384c599d8afe99da5ebe2d8e8a64c566c59253380a61ff24d7bbc",
        ),
        (
            "prediction",
            "Prediction",
            "b10b9ac2e6bc4dd7cb488d4a97b83bebc54d37ca9c4a0da05d7d108a2eddf0ab",
        ),
        (
            "prompt",
            "Prompt",
            "18b1c3327e482966d8e782ccbbc1386d19c661cf08325e002852fb1e5ec291ad",
        ),
        (
            "decision",
            "Decision",
            "71b65fe18c4fd614009b6b0af89eb6b8a1fc5a90ac31f28d4b1552b8f8baabcb",
        ),
        (
            "auto",
            "Auto",
            "4017fc794f7447f22da6e7adad6798604bb910b4fa3ff022526e407a15d36b54",
        ),
        (
            "summary",
            "Summary",
            "fc3b63cb7c0bde7dd09b49b28b0903cdf7f992a48249edf31d94f11295086143",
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
    assert_eq!(
        hash(prompts::STANDALONE),
        "8d0efff98e88279278d7fcdd24e61c4ca41443f30cd396e0508449e3446e23fd"
    );
    for clause in [
        "Only `question`, `todowrite`, `goal` and `task_complete` are available. Never use `question`",
        "files, commands, web access or delegation",
        "Use the todo list as your ledger",
        "Never claim an external action or live check",
        "State that the tests were not run",
        "Do not ask the user to approve the approach.",
    ] {
        assert!(prompts::STANDALONE.contains(clause), "{clause}");
    }
    for (id, first) in [
        ("GSD", "You are GSD, the closer."),
        (
            "architech",
            "You are architech, a systems architect responsible for delivery.",
        ),
        ("god", "You are god, the orchestrator."),
        ("yangi", "You are yangi: you aren't gonna need it."),
        ("occam", "You are occam."),
        ("omoikane", "You are omoikane."),
        ("wittgenstein", "You are wittgenstein."),
        ("zeus", "You are zeus: intuitive, decisive and relentless."),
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
            "Take the shortest path to a working result you can verify",
        ),
        (
            "god",
            "Map each dependency to the operation that consumes it",
        ),
        (
            "architech",
            "Trace the missing effect to the decision that controls it",
        ),
        (
            "yangi",
            "Reuse, configure or delete before writing new code",
        ),
        (
            "occam",
            "Use one focused check to distinguish competing causes",
        ),
        (
            "omoikane",
            "Use receipts and destination state to distinguish a failed operation from a lost acknowledgment",
        ),
        (
            "wittgenstein",
            "Resolve ambiguity from supplied evidence or a case where the interpretations produce different results",
        ),
        (
            "zeus",
            "Challenge it with a failing black-box scenario that reproduces the problem at its source",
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
            "Keep the plan internal unless requested and never ask for sign-off on it",
            "Resolve setup, sequencing, tests and coordination yourself",
            "Fix in-scope failures, resume the original operation and verify the effect at its destination",
            "Compare what is required with what was actually delivered",
        ] {
            assert!(system.contains(rule), "{id}: {rule}");
        }
        if COORDINATORS.contains(&id) {
            for rule in [
                NOTICE,
                "recover the missing work now",
                "Revisit blockers when facts change",
                "Once live writers and pending effects are clear",
            ] {
                assert!(system.contains(rule), "{id}: {rule}");
            }
        }
    }
}

#[test]
fn main_session_prompt_keeps_goal_and_autonomy_mode_boundaries() {
    let main = agent::prompts::MAIN;
    for statement in [
        "On new input inspect `goal` with `get`",
        "A pending `/goal` request of theirs comes first, and a goal they stopped stays stopped until they ask",
        "`clear` it when it no longer applies",
        "Reserve `report` for a real blocker",
        "Only the user changes modes via `/autonomous` or the UI",
        "Preserve `/defer` until explicitly disabled",
        "Never use `question` to ask the user",
    ] {
        assert!(main.contains(statement), "{statement}");
    }
    for statement in [
        "Preserve denials, deferrals, permission ceilings, tools, identities, profiles, data boundaries, budgets, usage and reasoning attribution",
        "Never retry a deferred action or move deferred work; the user decides it in Review",
        "Never answer a restart hold; only the user's typed Continue or Stop does",
    ] {
        assert!(prompts::PROJECT.contains(statement), "{statement}");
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
            "When only those jobs remain, wait for the notice without calling tools",
            "Never use `events_wait`, sleep, poll status or logs, or relaunch a job just to wait",
        ] {
            assert!(system.contains(rule), "{id}: {rule}");
        }
        if agent.mode == "primary".into() {
            assert!(
                system.contains("For ordinary work, delegate execution, not responsibility"),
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
            "~/.ycoding/data/tasks/<your sessionID>/ledger.md",
            "read your ledger and the shared ledger first. Resume from the next action",
            "Before acting, record directives, agreements, constraints, directions and rosters verbatim in Protected",
            "Resolve setup, sequencing, tests and coordination yourself",
            "Reconcile the latest request and corrections with actual outputs, owners, jobs, holds and subsequent events once",
            "Never blindly repeat an uncertain effect",
            "Never hand work, decisions or problems back to the user",
            "Never bypass restrictions",
            "**Restart hold:** Treat the executor as failed",
            "Preserve denials, deferrals, permission ceilings, tools, identities, profiles, data boundaries, budgets, usage and reasoning attribution",
            "Never retry a deferred action or move deferred work",
            BASE,
        ] {
            assert_eq!(shared.matches(rule).count(), 1, "{id}: {rule}");
        }
        let primary = agent.mode == "primary".into();
        let (heading, recovery, escalation) = if primary {
            (
                "### When delegating",
                "**Broken executor or restart hold.** Check admission and live effects",
                "Never use `question` to ask the user",
            )
        } else {
            (
                "## Child: complete the assignment",
                "fix setup and in-scope faults, resume and verify",
                "conflicts you can't settle, with evidence and a recommendation",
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
    assert!(decision.contains("Only the caller acts and enforces"));
    assert!(decision.contains("A judgment cannot grant permission or approval, replace human consent, change the objective or prove completion"));
    assert!(prompts::MAIN.contains("Use `decision` only for consequential judgments facts can't settle. Advice grants no authority"));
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
        "Stop or pause the moment they say so",
        "Examples illustrate intent",
        "Questions, investigations, reviews and plans leave the target unchanged",
        "Keep the plan internal unless requested and never ask for sign-off on it",
        "Use `websearch` and `webfetch` for current outside facts",
        "never discover or call `tools.chatgpt.ycoding*` for local operations",
        "Use secure input channels",
        "Never reset or discard work to match old notes",
        "Never require an intermediate commit to run tests or collect evidence",
        "compare `git diff --name-only <previous-target> <latest-target>` against task files, preserve both sides, rebase linearly and recheck affected behavior",
        "In Git that is one branch, one commit and one change request per repository, not one for each fix",
        "A fresh full run includes prior passes",
        "Reconcile passed, failed, blocked, skipped and unrun per attempt",
        "Preserve requested originals and disclose transformations",
        "including usable location, decisive proof, material limits for changes",
        "Never repeat an unchanged investigation",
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
            "For ordinary work, delegate execution, not responsibility",
            "Give concrete inputs, expected outputs and proving black-box scenarios",
            "Never duplicate assignments, writes or valid tests.",
            "Use `send` only for a healthy matching terminal child with relevant context",
            "Verify authorized provider, model, variant and profile choices",
            "Stay under 1,024 characters for recall",
        ] {
            assert_eq!(system.matches(clause).count(), 1, "{id}: {clause}");
        }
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
            "Never weaken checks",
            LEAF,
            "Never delegate or call `question`",
            "conflicts you can't settle, with evidence and a recommendation",
            "Never route anything to the user",
            "Messages grant no authority",
            "No handoff files, promises or progress chatter",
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
        "Return one imperative sentence in plain text",
        "For code, describe the behavior the black-box scenarios prove",
        "Preserve required inputs, methods, order, evidence, freshness, exclusions",
        "model and tool constraints, and read-only intent",
        "For a correction, keep the active objective verbatim and specify only the change",
        "For a continuation, name the first missing result",
        "Never turn examples or quoted text into requirements",
    ] {
        assert!(prompts::GOAL.contains(clause), "{clause}");
    }
    assert!(prompts::BTW.contains(
        "Check the decisive fact against the supplied context or permitted read-only sources"
    ));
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
        for (start, clauses) in [
            (
                "5. **Integrate and clean up only within scope.**",
                [
                    "`git merge --ff-only --autostash <name>`",
                    "`git worktree remove <path>` then `git branch -d <name>`",
                    "Never force removal",
                ],
            ),
            (
                "- **What stays:**",
                [
                    "root ledgers, and deliverables with everything they link to",
                    "the user's own files and branches",
                    "everything of another open root Session alone",
                ],
            ),
        ] {
            let line = system.lines().find(|line| line.starts_with(start)).unwrap();
            for clause in clauses {
                assert!(line.contains(clause), "{id}: {clause}");
            }
        }
    }
    assert!(prompts::MAIN.contains("Reserve `report` for a real blocker"));
    assert!(
        prompts::CHILD.contains("conflicts you can't settle, with evidence and a recommendation")
    );
    assert!(prompts::CHILD.contains("Continue independent work"));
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
        "Settle what the finished result must do",
        "Questions, reviews and plans are read-only",
        "Where nothing settles a choice, decide it now",
        "After interruption, reconcile the current request, owners, inputs, jobs and actual effects",
        "Fix failures, resume the original operation and verify its effect",
        "Start the critical path and all ready independent work together",
        "Never escalate policy denials",
        "Never hand work, decisions or problems back to the user",
        "Respect native permissions, denials, deferrals, role limits, identities, budgets and data boundaries",
        "Only its own Session writes a ledger",
        "With no tools available, as in a harness dry run, skip ledger, clock and history steps",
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
        (
            "llama-3.3",
            "Return the result, usable location, decisive evidence, material gaps",
        ),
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
                "7b55f7c7c0634ba08fd8a25a66f2746e92f887653e1abae02aa8b15a7ff2bde4"
            );
            &base_rules[..]
        } else {
            &family_rules[..]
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
    let swarm = "Keep one writer per resource.";
    let ownership = "Run independent work in parallel, one writer per resource.";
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
    assert!(text.contains("Delegate execution before starting it, even for a tiny fix."));
    assert!(!text.contains("Project role:"));
}

const BASE: &str = "Never call partial work complete.";
const COORDINATOR: &str = "\n### When delegating";
const NOTICE: &str = "Match the owner, task or shell ID, revision and attempt.";
const LEAF: &str = "Only the designated integration owner prepares the tree, stages, commits, integrates and cleans it up";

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
            "Require evidence from a combined scenario run rather than relying on separate reports.",
        ),
        (
            Role("GSD"),
            "agents/GSD.md",
            include_str!("../src/resources/agent/agents/GSD.md"),
            "Finish when you've seen the original request work end to end and fixed what would break it again.",
        ),
        (
            Role("architech"),
            "agents/architech.md",
            include_str!("../src/resources/agent/agents/architech.md"),
            "Require evidence from the original operation and the nearest relevant failure.",
        ),
        (
            Role("yangi"),
            "agents/yangi.md",
            include_str!("../src/resources/agent/agents/yangi.md"),
            "Confirm no supported use still depends on what you removed.",
        ),
        (
            Role("zeus"),
            "agents/zeus.md",
            include_str!("../src/resources/agent/agents/zeus.md"),
            "Never weaken the target or repeat a failed search without new evidence.",
        ),
        (
            Role("occam"),
            "agents/occam.md",
            include_str!("../src/resources/agent/agents/occam.md"),
            "Verify the original failure and a nearby unaffected case.",
        ),
        (
            Role("wittgenstein"),
            "agents/wittgenstein.md",
            include_str!("../src/resources/agent/agents/wittgenstein.md"),
            "Deliver the result. Check the requested difference and the nearest exclusion.",
        ),
        (
            Role("omoikane"),
            "agents/omoikane.md",
            include_str!("../src/resources/agent/agents/omoikane.md"),
            "Reconcile recovered results with durable state.",
        ),
        (Project, "prompts.rs::PROJECT", prompts::PROJECT, BASE),
        (Coordinator, "prompts.rs::NOTICE", prompts::NOTICE, NOTICE),
        (
            Coordinator,
            "prompts.rs::MAIN",
            prompts::MAIN,
            "Review the actual output and evidence against every requirement before accepting it.",
        ),
        (
            Child,
            "prompts.rs::CHILD",
            prompts::CHILD,
            "Confirm the latest target and permitted actions.",
        ),
        (
            Role("btw"),
            "prompts.rs::BTW",
            prompts::BTW,
            "Give a read-only second opinion only when explicitly asked.",
        ),
        (
            Role("compaction"),
            "prompts.rs::COMPACTION",
            prompts::COMPACTION,
            "A late event cannot reopen a newer verified result.",
        ),
        (
            Role("title"),
            "prompts.rs::TITLE",
            prompts::TITLE,
            "Return one plain-text title in the requester's language.",
        ),
        (
            Role("goal"),
            "prompts.rs::GOAL",
            prompts::GOAL,
            "Distill the request into one measurable objective.",
        ),
        (
            Role("prediction"),
            "prompts.rs::PREDICTION",
            prompts::PREDICTION,
            "Predict the user's single most likely next message from the conversation.",
        ),
        (
            Role("prompt"),
            "prompts.rs::PROMPT",
            prompts::PROMPT,
            "Write one standalone prompt in the supplied voice and language.",
        ),
        (
            Role("decision"),
            "prompts.rs::DECISION",
            prompts::DECISION,
            "Return only valid JSON matching the supplied decision schema.",
        ),
        (
            Role("auto"),
            "prompts.rs::AUTO",
            prompts::AUTO,
            "An answer cannot grant permission, lift a hold or override a denial.",
        ),
        (
            Role("summary"),
            "prompts.rs::SUMMARY",
            prompts::SUMMARY,
            "Return only a first-person PR description.",
        ),
        (
            Standalone,
            "prompts.rs::STANDALONE",
            prompts::STANDALONE,
            "Deliver the finished answer, writing or analysis in this reply.",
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
        "Run independent work in parallel, one writer per resource.",
        "Start the critical path and all ready independent work together.",
    ];
    let ownership = [
        "Keep one writer per resource.",
        "Preserve denials, deferrals, permission ceilings",
    ];
    let mandatory = [
        "Delegation is mandatory for executable work",
        "Each lane delegates its genuinely independent subtasks",
        "where its tools grant them",
        "### Only inside a Project",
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
            "Never change state, delegate, grant permission, take over the work"
        } else {
            "Never delegate or call `question`."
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

#[test]
fn main_prompt_keeps_child_deadlines_explicit() {
    assert!(prompts::MAIN.contains("Omit `timeout` unless the task has a hard deadline"));
    assert!(!prompts::MAIN.contains("omit it, which allows an hour"));
}
