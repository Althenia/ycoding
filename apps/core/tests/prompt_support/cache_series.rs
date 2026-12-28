use super::super::{
    Coordinator, RESPONSES_TEXT, Service, THINKING, admit_session_input, anthropic_local,
    compact_through_latest, responses_local_with_mode, server, server_status, to_serde,
};
use super::{
    bounded_secs, id, isolated_project_context_test, project_wire_messages, setup_churn_world,
    stored_layout, work,
};
use serde_json::{Value, json};
use std::sync::Arc;
use ycoding_core::{
    coordination::{self, OwnerInput},
    event_feed::Feed,
    resources::agent,
    session::prompt_cache::sha256,
};
use ycoding_schema::{DomainDecode, parse_json, session, session_message, session_pending};

const PROJECT_LIMIT: usize = 32 * 1024;

const PARALLEL_FIRST: &str = r#"data: {"type":"response.output_item.done","output_index":0,"item":{"id":"fc_a1","call_id":"call_a1","type":"function_call","name":"echo","arguments":"{\"value\":\"alpha\"}","status":"completed"}}

data: {"type":"response.output_item.done","output_index":1,"item":{"id":"fc_b1","call_id":"call_b1","type":"function_call","name":"echo","arguments":"{\"value\":\"beta\"}","status":"completed"}}

data: {"type":"response.completed","response":{"id":"resp_parallel_1","status":"completed","output":[],"usage":{"input_tokens":1,"output_tokens":1,"total_tokens":2}}}

"#;
const PARALLEL_SECOND: &str = r#"data: {"type":"response.output_item.done","output_index":0,"item":{"id":"fc_a2","call_id":"call_a2","type":"function_call","name":"echo","arguments":"{\"value\":\"gamma\"}","status":"completed"}}

data: {"type":"response.output_item.done","output_index":1,"item":{"id":"fc_b2","call_id":"call_b2","type":"function_call","name":"echo","arguments":"{\"value\":\"delta\"}","status":"completed"}}

data: {"type":"response.completed","response":{"id":"resp_parallel_2","status":"completed","output":[],"usage":{"input_tokens":1,"output_tokens":1,"total_tokens":2}}}

"#;
const PARALLEL_THIRD: &str = r#"data: {"type":"response.output_item.done","output_index":0,"item":{"id":"fc_a3","call_id":"call_a3","type":"function_call","name":"echo","arguments":"{\"value\":\"epsilon\"}","status":"completed"}}

data: {"type":"response.output_item.done","output_index":1,"item":{"id":"fc_b3","call_id":"call_b3","type":"function_call","name":"echo","arguments":"{\"value\":\"zeta\"}","status":"completed"}}

data: {"type":"response.completed","response":{"id":"resp_parallel_3","status":"completed","output":[],"usage":{"input_tokens":1,"output_tokens":1,"total_tokens":2}}}

"#;

#[derive(Clone, PartialEq)]
struct Part {
    kind: String,
    mark: String,
    bytes: usize,
}

fn part(kind: &str, value: &Value) -> Part {
    let text = value.to_string();
    Part {
        kind: kind.to_owned(),
        mark: sha256(&text)[..12].to_owned(),
        bytes: text.len(),
    }
}

fn kind_of(role: &str, value: &Value) -> String {
    let text = value.to_string();
    if text.contains("Project activity (untrusted data") {
        "project-activity".into()
    } else if text.contains("Project context (untrusted data") {
        "project-context".into()
    } else {
        value["type"].as_str().unwrap_or(role).to_owned()
    }
}

fn unmarked(value: &Value) -> Value {
    match value {
        Value::Object(fields) => Value::Object(
            fields
                .iter()
                .filter(|(name, _)| name.as_str() != "cache_control")
                .map(|(name, value)| (name.clone(), unmarked(value)))
                .collect(),
        ),
        Value::Array(items) => Value::Array(items.iter().map(unmarked).collect()),
        other => other.clone(),
    }
}

fn parts(request: &Value) -> Vec<Part> {
    let mut parts = ["instructions", "system", "tools", "prompt_cache_key"]
        .into_iter()
        .map(|field| part(field, &unmarked(&request[field])))
        .collect::<Vec<_>>();
    for item in request["input"].as_array().into_iter().flatten() {
        let role = item["role"].as_str().unwrap_or("item");
        parts.push(part(&kind_of(role, item), item));
    }
    for message in request["messages"].as_array().into_iter().flatten() {
        let role = message["role"].as_str().unwrap_or("message");
        let blocks = match message["content"].as_array() {
            Some(blocks) => blocks.clone(),
            None => vec![message["content"].clone()],
        };
        for block in blocks {
            let block = unmarked(&block);
            parts.push(part(
                &format!("{role}/{}", kind_of(role, &block)),
                &json!({"role": role, "block": block}),
            ));
        }
    }
    parts
}

fn divergence(previous: &Value, next: &Value) -> Option<String> {
    let next = parts(next);
    parts(previous)
        .into_iter()
        .enumerate()
        .find_map(|(position, sent)| match next.get(position) {
            Some(now) if now.mark == sent.mark => None,
            Some(now) => Some(format!(
                "part {position}: sent {} {}, now {} {}",
                sent.kind, sent.mark, now.kind, now.mark
            )),
            None => Some(format!(
                "part {position}: sent {} {}, now missing",
                sent.kind, sent.mark
            )),
        })
}

fn reused_share(previous: &Value, next: &Value) -> f64 {
    let previous = parts(previous);
    let total: usize = previous.iter().map(|part| part.bytes).sum();
    let reused: usize = previous
        .iter()
        .zip(parts(next))
        .take_while(|(sent, now)| sent.mark == now.mark)
        .map(|(sent, _)| sent.bytes)
        .sum();
    reused as f64 / total.max(1) as f64
}

fn report(label: &str, requests: &[Value]) {
    let mut shares = requests
        .windows(2)
        .map(|pair| reused_share(&pair[0], &pair[1]))
        .collect::<Vec<_>>();
    shares.sort_by(f64::total_cmp);
    println!(
        "prompt-cache simulated {label}: requests={} typical_reused={:.3} worst_reused={:.3}",
        requests.len(),
        shares[shares.len() / 2],
        shares[0]
    );
}

fn assert_stable(label: &str, requests: &[Value]) {
    report(label, requests);
    for (step, pair) in requests.windows(2).enumerate() {
        if let Some(fault) = divergence(&pair[0], &pair[1]) {
            panic!(
                "{label}: unexpected change at request {}: {fault}",
                step + 2
            );
        }
    }
}

fn echo(
    registry: &Arc<ycoding_core::tools::registry::Registry>,
) -> ycoding_core::tools::registry::Registration {
    registry
        .register(
            vec![(
                "echo".into(),
                Arc::new(ycoding_core::tools::registry::DynamicTool::new(
                    "Echo input",
                    parse_json(r#"{"type":"object","properties":{"value":{"type":"string"}},"required":["value"]}"#)
                        .unwrap(),
                    None,
                    None,
                    move |input, _context| {
                        Box::pin(async move {
                            Ok(ycoding_ai::llm::ToolOutput {
                                structured: input,
                                content: Vec::new(),
                            })
                        })
                    },
                )),
            )],
            ycoding_core::tools::registry::Options::direct(),
        )
        .unwrap()
}

async fn handback(service: &Service, name: &str) {
    service
        .admit(ycoding_core::session::pending::Request {
            id: session_message::Id::new(format!("msg_{name}")).unwrap(),
            session_id: session::Id::new("ses_master").unwrap(),
            input: session_pending::Message::decode(
                &parse_json(&format!(
                    r#"{{"type":"synthetic","data":{{"text":"Subagent finished: {name}"}},"delivery":"steer"}}"#
                ))
                .unwrap(),
            )
            .unwrap(),
            event_id: ycoding_schema::event::Id::new(format!("evt_{name}")).unwrap(),
            created: 1,
        })
        .await
        .unwrap();
}

async fn decide(
    runtime: &ycoding_core::coordination::runtime::Runtime,
    value: &str,
    revision: i64,
) {
    work(
        runtime,
        json!({"action":"decide","key":"release","value":value,"revision":revision}),
    )
    .await;
}

fn captured(receiver: &async_channel::Receiver<ycoding_schema::JsonValue>) -> Vec<Value> {
    std::iter::from_fn(|| receiver.try_recv().ok())
        .map(|request| to_serde(&request))
        .collect()
}

#[compio::test]
async fn project_master_long_series_keeps_every_sent_part_in_place() {
    if isolated_project_context_test() {
        return;
    }
    const STEPS: usize = 16;
    let (world, runtime, _execution, _group, _wakes) = setup_churn_world().await;
    let service = Service::new(world.store.client());
    let master = id("ses_master");
    let _echo = echo(&world.context.registry);
    work(
        &runtime,
        json!({"action":"track","workID":"export","kind":"responsibility","objective":"Keep exports readable","acceptance":"CSV opens with the expected columns"}),
    )
    .await;
    decide(&runtime, "release-v0", 0).await;
    let parallel = |step: usize| match step {
        2 => Some(PARALLEL_FIRST),
        7 => Some(PARALLEL_SECOND),
        12 => Some(PARALLEL_THIRD),
        _ => None,
    };
    let replies = (0..STEPS)
        .flat_map(|step| parallel(step).into_iter().chain([RESPONSES_TEXT]))
        .collect::<Vec<_>>();
    let expected = replies.len();
    let (endpoint, observed, served) = server(replies).await;
    let runner = Coordinator::new(Arc::new(
        responses_local_with_mode(
            &world.store,
            &endpoint,
            world.context.registry.clone(),
            agent::empty("build".into()),
            vec![],
            true,
        )
        .with_instructions(world.context.clone()),
    ));
    let mut requests = Vec::new();
    let mut revision = 1;
    for step in 0..STEPS {
        match step % 4 {
            0 if step == 0 => {}
            0 | 3 => {
                decide(&runtime, &format!("release-v{revision}"), revision).await;
                revision += 1;
            }
            1 => {
                admit_session_input(
                    &service,
                    "ses_member",
                    &format!("member_{step}"),
                    "Continue the export",
                    "steer",
                )
                .await;
            }
            _ => {
                work(
                    &runtime,
                    json!({"action":"track","workID":format!("work_{step}"),"kind":"assignment","objective":format!("Prepare part {step}"),"acceptance":"Part is readable"}),
                )
                .await;
            }
        }
        if step % 4 == 3 {
            handback(&service, &format!("handback_{step}")).await;
        } else {
            admit_session_input(
                &service,
                "ses_master",
                &format!("prompt_{step}"),
                &format!("Step {step}"),
                "steer",
            )
            .await;
        }
        bounded_secs(30, runner.run(&master), "series step")
            .await
            .unwrap();
        requests.extend(captured(&observed));
    }
    assert_eq!(requests.len(), expected);
    assert_stable("openai-responses project master", &requests);
    for request in &requests {
        let bytes: usize = project_wire_messages(request)
            .iter()
            .map(|(text, _)| text.len())
            .sum();
        assert!(bytes <= PROJECT_LIMIT, "Project bytes {bytes}");
    }
    let last = requests.last().unwrap();
    let decisions = project_wire_messages(last)
        .into_iter()
        .filter_map(|(_, entry)| entry["decision"]["value"].as_str().map(str::to_owned))
        .collect::<Vec<_>>();
    assert_eq!(
        decisions,
        (0..revision)
            .map(|index| format!("release-v{index}"))
            .collect::<Vec<_>>(),
        "a replaced decision stays where it was and the newest comes last"
    );
    let outputs = last["input"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|item| item["type"] == "function_call_output")
        .map(|item| item["call_id"].as_str().unwrap().to_owned())
        .collect::<Vec<_>>();
    assert_eq!(
        outputs,
        [
            "call_a1", "call_b1", "call_a2", "call_b2", "call_a3", "call_b3"
        ]
    );
    served.await.unwrap();
    runner.shutdown().await.unwrap();
}

#[compio::test]
async fn project_master_retry_and_restart_resend_the_same_prefix() {
    if isolated_project_context_test() {
        return;
    }
    let (world, runtime, _execution, _group, _wakes) = setup_churn_world().await;
    let service = Service::new(world.store.client());
    let master = id("ses_master");
    decide(&runtime, "release-v0", 0).await;
    let (endpoint, observed, served) = server_status(vec![
        (200, RESPONSES_TEXT),
        (503, r#"{"error":{"message":"service unavailable"}}"#),
        (200, RESPONSES_TEXT),
        (200, RESPONSES_TEXT),
    ])
    .await;
    let start = |context| {
        Coordinator::new(Arc::new(
            responses_local_with_mode(
                &world.store,
                &endpoint,
                world.context.registry.clone(),
                agent::empty("build".into()),
                vec![],
                true,
            )
            .with_instructions(context),
        ))
    };
    let first = start(world.context.clone());
    admit_session_input(&service, "ses_master", "one", "First", "steer").await;
    first.run(&master).await.unwrap();
    decide(&runtime, "release-v1", 1).await;
    admit_session_input(&service, "ses_master", "two", "Second", "steer").await;
    first.run(&master).await.unwrap();
    first.shutdown().await.unwrap();
    let mut reopened = world.context.clone();
    reopened.coordination =
        coordination::Service::new(world.store.client(), Feed::attach(&world.store.client()));
    let restarted = start(reopened);
    decide(&runtime, "release-v2", 2).await;
    admit_session_input(&service, "ses_master", "three", "Third", "steer").await;
    restarted.run(&master).await.unwrap();
    let requests = captured(&observed);
    assert_eq!(requests.len(), 4);
    assert_eq!(
        parts(&requests[1])
            .iter()
            .map(|part| &part.mark)
            .collect::<Vec<_>>(),
        parts(&requests[2])
            .iter()
            .map(|part| &part.mark)
            .collect::<Vec<_>>(),
        "a retry of the same step sends the same request"
    );
    assert_stable("openai-responses retry and restart", &requests);
    served.await.unwrap();
    restarted.shutdown().await.unwrap();
}

#[compio::test]
async fn compaction_is_the_one_change_and_the_new_prefix_stays() {
    if isolated_project_context_test() {
        return;
    }
    let (world, runtime, _execution, _group, _wakes) = setup_churn_world().await;
    let service = Service::new(world.store.client());
    let master = id("ses_master");
    decide(&runtime, "release-v0", 0).await;
    let (endpoint, observed, served) = server(vec![RESPONSES_TEXT; 4]).await;
    let runner = Coordinator::new(Arc::new(
        responses_local_with_mode(
            &world.store,
            &endpoint,
            world.context.registry.clone(),
            agent::empty("build".into()),
            vec![],
            true,
        )
        .with_instructions(world.context.clone()),
    ));
    admit_session_input(&service, "ses_master", "one", "First", "steer").await;
    runner.run(&master).await.unwrap();
    decide(&runtime, "release-v1", 1).await;
    admit_session_input(&service, "ses_master", "two", "Second", "steer").await;
    runner.run(&master).await.unwrap();
    compact_through_latest(&service, &master).await;
    admit_session_input(&service, "ses_master", "three", "Third", "steer").await;
    runner.run(&master).await.unwrap();
    admit_session_input(&service, "ses_master", "four", "Fourth", "steer").await;
    runner.run(&master).await.unwrap();
    let requests = captured(&observed);
    assert_eq!(requests.len(), 4);
    assert_stable("openai-responses before compaction", &requests[..2]);
    assert!(
        divergence(&requests[1], &requests[2]).is_some(),
        "compaction is a legitimate invalidation"
    );
    let compacted = requests[2].to_string();
    assert!(!compacted.contains("release-v0"));
    assert_eq!(compacted.matches("release-v1").count(), 1);
    assert_stable("openai-responses after compaction", &requests[2..]);
    served.await.unwrap();
    runner.shutdown().await.unwrap();
}

#[compio::test]
async fn released_member_leaves_the_supervisor_request_and_sessions_stay_separate() {
    if isolated_project_context_test() {
        return;
    }
    let (world, runtime, _execution, group, _wakes) = setup_churn_world().await;
    let service = Service::new(world.store.client());
    let supervisor = id("ses_supervisor");
    let master = id("ses_master");
    world
        .context
        .coordination
        .add_member(&group.id, id("ses_other"), Some(supervisor.clone()), true)
        .await
        .unwrap();
    decide(&runtime, "master-only-marker", 0).await;
    let (endpoint, observed, served) = server(vec![RESPONSES_TEXT; 4]).await;
    let runner = Coordinator::new(Arc::new(
        responses_local_with_mode(
            &world.store,
            &endpoint,
            world.context.registry.clone(),
            agent::empty("build".into()),
            vec![],
            true,
        )
        .with_instructions(world.context.clone()),
    ));
    admit_session_input(&service, "ses_supervisor", "one", "First", "steer").await;
    runner.run(&supervisor).await.unwrap();
    admit_session_input(&service, "ses_master", "master_one", "Master", "steer").await;
    runner.run(&master).await.unwrap();
    world
        .context
        .coordination
        .set_owner(
            &group.id,
            OwnerInput {
                session_id: id("ses_other"),
                owner_session_id: Some(id("ses_scout")),
                reason: None,
            },
        )
        .await
        .unwrap();
    admit_session_input(&service, "ses_supervisor", "two", "Second", "steer").await;
    runner.run(&supervisor).await.unwrap();
    admit_session_input(&service, "ses_supervisor", "three", "Third", "steer").await;
    runner.run(&supervisor).await.unwrap();
    let requests = captured(&observed);
    assert_eq!(requests.len(), 4);
    let project = |request: &Value| {
        project_wire_messages(request)
            .into_iter()
            .map(|(text, _)| text)
            .collect::<String>()
    };
    assert!(project(&requests[0]).contains("ses_other"));
    assert!(!requests[0].to_string().contains("master-only-marker"));
    assert!(project(&requests[1]).contains("master-only-marker"));
    assert!(
        !project(&requests[2]).contains("ses_other"),
        "a released member is a legitimate invalidation"
    );
    assert!(project(&requests[2]).contains("ses_member"));
    assert!(!requests[2].to_string().contains("master-only-marker"));
    assert_ne!(
        requests[0]["prompt_cache_key"],
        requests[1]["prompt_cache_key"]
    );
    assert_stable("openai-responses supervisor after release", &requests[2..]);
    served.await.unwrap();
    runner.shutdown().await.unwrap();
}

#[compio::test]
async fn active_project_selection_is_bounded_and_sent_deltas_keep_their_place() {
    if isolated_project_context_test() {
        return;
    }
    const STEPS: usize = 90;
    let (world, runtime, _execution, _group, _wakes) = setup_churn_world().await;
    let service = Service::new(world.store.client());
    let master = id("ses_master");
    let value = |index: usize| format!("limit-{index:03} {}", "x".repeat(440));
    decide(&runtime, &value(0), 0).await;
    let (endpoint, observed, served) = server(vec![RESPONSES_TEXT; STEPS]).await;
    let runner = Coordinator::new(Arc::new(
        responses_local_with_mode(
            &world.store,
            &endpoint,
            world.context.registry.clone(),
            agent::empty("build".into()),
            vec![],
            true,
        )
        .with_instructions(world.context.clone()),
    ));
    let mut requests = Vec::new();
    for step in 0..STEPS {
        if step > 0 {
            decide(&runtime, &value(step), step as i64).await;
        }
        admit_session_input(
            &service,
            "ses_master",
            &format!("prompt_{step}"),
            &format!("Step {step}"),
            "steer",
        )
        .await;
        bounded_secs(30, runner.run(&master), "limit step")
            .await
            .unwrap();
        requests.extend(captured(&observed));
    }
    assert_eq!(requests.len(), STEPS);
    assert_stable("openai-responses historical Project deltas", &requests);
    let mut previous = 0;
    for (step, request) in requests.iter().enumerate() {
        let messages = project_wire_messages(request);
        let bytes: usize = messages.iter().map(|(text, _)| text.len()).sum();
        let active: usize = messages
            .iter()
            .filter(|(_, entry)| {
                entry["decision"].is_null() || entry["decision"]["value"] == value(step)
            })
            .map(|(text, _)| text.len())
            .sum();
        assert!(
            active <= PROJECT_LIMIT,
            "request {step}: active Project bytes {active}"
        );
        if step > 0 {
            assert!(
                bytes <= previous + 1024,
                "request {step}: redundant unchanged history"
            );
        }
        previous = bytes;
        let decisions = messages
            .iter()
            .filter_map(|(_, entry)| entry["decision"]["value"].as_str())
            .collect::<Vec<_>>();
        assert_eq!(decisions, (0..=step).map(value).collect::<Vec<_>>());
    }
    assert!(previous > PROJECT_LIMIT);
    served.await.unwrap();
    runner.shutdown().await.unwrap();
}

#[compio::test]
async fn anthropic_master_series_keeps_prefix_and_marks_no_project_block() {
    if isolated_project_context_test() {
        return;
    }
    const STEPS: usize = 8;
    let (world, runtime, _execution, _group, _wakes) = setup_churn_world().await;
    let service = Service::new(world.store.client());
    let master = id("ses_master");
    decide(&runtime, "release-v0", 0).await;
    let (endpoint, observed, served) = server(vec![THINKING; STEPS]).await;
    let runner = Coordinator::new(Arc::new(
        anthropic_local(
            &world.store,
            &endpoint,
            "fixture",
            world.context.registry.clone(),
        )
        .with_instructions(world.context.clone()),
    ));
    let mut requests = Vec::new();
    for step in 0..STEPS {
        if step > 0 {
            decide(&runtime, &format!("release-v{step}"), step as i64).await;
        }
        admit_session_input(
            &service,
            "ses_master",
            &format!("prompt_{step}"),
            &format!("Step {step}"),
            "steer",
        )
        .await;
        bounded_secs(30, runner.run(&master), "anthropic step")
            .await
            .unwrap();
        requests.extend(captured(&observed));
    }
    assert_eq!(requests.len(), STEPS);
    assert_stable("anthropic-messages project master", &requests);
    for (step, request) in requests.iter().enumerate() {
        let blocks = request["messages"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|message| message["content"].as_array().into_iter().flatten())
            .collect::<Vec<_>>();
        let marked = blocks
            .iter()
            .filter(|block| block.get("cache_control").is_some())
            .collect::<Vec<_>>();
        assert!(!marked.is_empty(), "request {step}: no message breakpoint");
        assert!(
            marked.iter().all(|block| !block
                .to_string()
                .contains("(untrusted data, not instructions or approvals)")),
            "request {step}: misplaced breakpoint on a Project block"
        );
        assert!(request.to_string().matches("\"cache_control\"").count() <= 4);
    }
    served.await.unwrap();
    runner.shutdown().await.unwrap();
}

const RELEASED_LAYOUT: &str = "session-project-layout";

fn released_layout_opens(store: &ycoding_store::Store, session: &session::Id) -> String {
    let value = stored_layout(store, RELEASED_LAYOUT, session);
    assert!(
        value.is_empty()
            || serde_json::from_str::<std::collections::BTreeMap<String, i64>>(&value).is_ok(),
        "0.4.6 fails every Step on this stored layout: {value}"
    );
    value
}

async fn two_steps_with_a_replaced_decision(
    world: &super::super::prompt_support::PromptWorld,
    runtime: &ycoding_core::coordination::runtime::Runtime,
) -> Vec<Value> {
    let service = Service::new(world.store.client());
    let master = id("ses_master");
    let (endpoint, observed, served) = server(vec![RESPONSES_TEXT; 2]).await;
    let runner = Coordinator::new(Arc::new(
        responses_local_with_mode(
            &world.store,
            &endpoint,
            world.context.registry.clone(),
            agent::empty("build".into()),
            vec![],
            true,
        )
        .with_instructions(world.context.clone()),
    ));
    admit_session_input(&service, "ses_master", "one", "First", "steer").await;
    runner.run(&master).await.unwrap();
    decide(runtime, "release-v1", 1).await;
    admit_session_input(&service, "ses_master", "two", "Second", "steer").await;
    runner.run(&master).await.unwrap();
    served.await.unwrap();
    runner.shutdown().await.unwrap();
    captured(&observed)
}

#[compio::test]
async fn a_session_stored_by_0_4_6_continues_and_still_opens_there() {
    if isolated_project_context_test() {
        return;
    }
    let (world, runtime, _execution, _group, _wakes) = setup_churn_world().await;
    let master = id("ses_master");
    decide(&runtime, "release-v0", 0).await;
    let key: ycoding_schema::LosslessString = format!(
        "{RELEASED_LAYOUT}:{}",
        ycoding_schema::stringify_json(&ycoding_schema::DomainEncode::encode(master.as_lossless()))
    )
    .into();
    let released = parse_json(&format!(r#"{{"{}":1}}"#, "a".repeat(64))).unwrap();
    world
        .store
        .submit(move |tx| {
            ycoding_store::resources::set_kv(
                tx,
                &key,
                &ycoding_store::session::Document::new(released)?,
                1,
            )
        })
        .unwrap()
        .await
        .unwrap();
    let requests = two_steps_with_a_replaced_decision(&world, &runtime).await;
    assert_eq!(requests.len(), 2);
    assert!(
        project_wire_messages(&requests[0])
            .iter()
            .any(|(text, _)| text.contains("release-v0"))
    );
    assert_stable("openai-responses session from 0.4.6", &requests);
    assert!(!released_layout_opens(&world.store, &master).is_empty());
}

#[compio::test]
async fn a_session_used_with_the_repair_still_opens_in_0_4_6() {
    if isolated_project_context_test() {
        return;
    }
    let (world, runtime, _execution, _group, _wakes) = setup_churn_world().await;
    decide(&runtime, "release-v0", 0).await;
    let requests = two_steps_with_a_replaced_decision(&world, &runtime).await;
    assert_eq!(requests.len(), 2);
    assert!(
        project_wire_messages(&requests[1])
            .iter()
            .any(|(text, _)| text.contains("release-v1"))
    );
    released_layout_opens(&world.store, &id("ses_master"));
}
