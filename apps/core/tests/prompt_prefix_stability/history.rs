use super::*;
use serde_json::Value;
use ycoding_core::tools::{builtin::session_control::SessionControl, registry::Options};

const DIRECT: &str = r#"data: {"type":"response.output_item.done","output_index":0,"item":{"id":"fc_earlier","call_id":"call_earlier","type":"function_call","name":"session_control","arguments":"{\"action\":\"history\",\"search\":\"northstar\"}","status":"completed"}}

data: {"type":"response.completed","response":{"id":"resp_direct","status":"completed","output":[],"usage":{"input_tokens":1,"output_tokens":1}}}

"#;
const NESTED: &str = r#"data: {"type":"response.output_item.done","output_index":0,"item":{"id":"fc_nested","call_id":"call_nested","type":"function_call","name":"execute","arguments":"{\"code\":\"return [await tools.session_control({action:'history',search:'southgate'}),await tools.session_control({action:'history',search:'unused'})]\"}","status":"completed"}}

data: {"type":"response.completed","response":{"id":"resp_nested","status":"completed","output":[],"usage":{"input_tokens":1,"output_tokens":1}}}

"#;

#[compio::test]
async fn direct_and_nested_history_keep_one_bounded_result_through_retry_and_reopen() {
    let fixture = tool_fixture::ToolFixture::new();
    let store = &fixture.authority.store;
    initial_context_for(store, "ses_tool");
    let sessions = Service::new(store.client());
    let id = fixture.context().session_id;
    let location = sessions.get_async(&id).await.unwrap().unwrap().location;
    let tools = Arc::new(fixture.registry());
    let registration = tools
        .register(
            vec![(
                "session_control".into(),
                Arc::new(SessionControl {
                    sessions: sessions.clone(),
                    policy: fixture.policy.clone(),
                }),
            )],
            Options::direct(),
        )
        .unwrap();
    let (seen, calls) = async_channel::unbounded();
    let _observe = tools.hooks.before(Arc::new(move |event| {
        seen.try_send(event.tool.clone()).unwrap();
        Box::pin(async move { Ok(event) })
    }));
    let (endpoint, requests, server) = server_status(vec![
        (200, DIRECT),
        (200, NESTED),
        (429, r#"{"error":{"message":"rate limited"}}"#),
        (200, RESPONSES_TEXT),
        (200, RESPONSES_FINAL_ANSWER),
    ])
    .await;
    let clock = Arc::new(SteadyClock::new());
    let open = || {
        let mut agent = agent::empty("test".into());
        agent.system = Some("Use only recorded facts.".into());
        let mut services = responses_services_custom(
            store,
            &endpoint,
            tools.clone(),
            vec![agent],
            vec![],
            clock.clone(),
            false,
            true,
        );
        services.location = location.clone();
        Coordinator::new(Arc::new(Local::new(services)))
    };
    let padding = "ก้👩‍💻\n\t\"\\".repeat(480);
    let prompt = format!("{padding}northstar=42{padding}southgate=7{padding}");
    admit_session_input(&sessions, "ses_tool", "directions", &prompt, "steer").await;
    let first = open();
    first.run(&id).await.unwrap();
    first.shutdown().await.unwrap();
    drop(first);
    let reopened = open();
    let followup = "Continue using the available evidence.";
    admit_session_input(&sessions, "ses_tool", "later", followup, "steer").await;
    reopened.run(&id).await.unwrap();
    reopened.shutdown().await.unwrap();
    drop(reopened);
    server.await.unwrap();
    let recorded = history_values(&sessions, &id);
    drop(registration);
    fixture.cleanup();

    for expected in [
        "session_control",
        "execute",
        "session_control",
        "session_control",
    ] {
        assert_eq!(calls.try_recv().unwrap(), expected);
    }
    assert!(calls.is_empty());
    let records = std::array::from_fn::<_, 5, _>(|_| requests.try_recv().unwrap());
    assert!(requests.is_empty());
    for (pair, step) in records
        .windows(2)
        .zip(["direct", "nested", "retry", "reopen"])
    {
        if let Err(error) = check_prefix(&pair[0], &pair[1], step) {
            panic!("{}", error.lines().next().unwrap());
        }
    }
    let [first, direct, nested, retry, next] = records.each_ref().map(to_serde);
    for request in [&first, &direct, &nested, &retry, &next] {
        assert_eq!(request["_testRequestLine"], "POST /responses HTTP/1.1");
        assert_eq!(request["model"], "gpt-5.5");
        assert!(request.get("previous_response_id").is_none());
    }
    assert!(
        first["prompt_cache_key"]
            .as_str()
            .is_some_and(|key| !key.is_empty())
    );
    let description = first["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|tool| tool["name"] == "session_control")
        .unwrap()["description"]
        .as_str()
        .unwrap();
    assert!(description.contains("Normally two fresh lookups"));
    assert!(description.contains("exact next") && description.contains("unfinished search"));
    assert!(description.contains("stop:budget") && !description.contains("four lookups"));
    for request in [&direct, &nested, &retry, &next] {
        assert!(
            first["tools"] == request["tools"],
            "tool definitions changed"
        );
        assert!(
            first["prompt_cache_key"] == request["prompt_cache_key"],
            "cache key changed"
        );
    }
    let mut bytes = 0;
    for (before, after, name, call_id) in [
        (&first, &direct, "session_control", "call_earlier"),
        (&direct, &nested, "execute", "call_nested"),
    ] {
        let start = before["input"].as_array().unwrap().len();
        let [call, result] = &after["input"].as_array().unwrap()[start..] else {
            panic!("expected one call/result pair for {name}");
        };
        assert_eq!(call["type"], "function_call");
        assert_eq!(call["name"], name);
        assert_eq!(call["call_id"], call_id);
        assert_eq!(result["type"], "function_call_output");
        assert_eq!(result["call_id"], call_id);
        let encoded = result.to_string().len();
        bytes += encoded;
        let output: Value = serde_json::from_str(&responses_item_text(result)).unwrap();
        if name == "session_control" {
            assert!(encoded <= 2048);
            assert_eq!(output["lookup"], "scan");
            assert_eq!(output["messageID"], "msg_directions");
            assert!(output["text"].as_str().unwrap().contains("northstar=42"));
        } else {
            assert_eq!(output.as_array().unwrap().len(), 2);
            assert_eq!(output[0]["lookup"], "scan");
            assert!(output[0]["text"].as_str().unwrap().contains("southgate=7"));
            assert_eq!(output[1]["stop"], "budget");
            let tool = recorded
                .iter()
                .filter_map(|entry| entry["content"].as_array())
                .flatten()
                .find(|part| part["id"] == call_id)
                .unwrap();
            let audit = tool["state"]["structured"]["toolCalls"].as_array().unwrap();
            assert_eq!(audit.len(), 2);
            for (index, item) in audit.iter().enumerate() {
                assert_eq!(item["index"], index);
                assert_eq!(item["status"], "completed");
                assert_eq!(item["structured"], output[index]);
            }
        }
    }
    assert!(bytes <= 8192);
    assert_eq!(nested["input"], retry["input"]);
    let count = retry["input"].as_array().unwrap().len();
    let [answer, user] = &next["input"].as_array().unwrap()[count..] else {
        panic!("unexpected replay after reopening");
    };
    assert_eq!(answer["role"], "assistant");
    assert_eq!(user["role"], "user");
    assert_eq!(responses_item_text(user), followup);
}
