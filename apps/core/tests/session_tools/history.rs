use super::*;
use serde_json::{Value, json};
use std::collections::BTreeSet;
use ycoding_core::session::{
    history::{Decision, Next, Progress},
    usage_attribution,
};
use ycoding_schema::stringify_json;
use ycoding_store::{
    ReadStatement, TableSpec,
    session::{Message, MessageTable, TranscriptBodyTable},
};

const ORDINARY: &str = "Recover a missing fact.";
const EXPLICIT: &str = "Read the full session history.";
const SEARCH_BYTES: usize = 2048;
const PAGE_BYTES: usize = 8192;

async fn measured() -> (Harness, ReadStatement) {
    let fixture = ToolFixture::new();
    let reads = fixture.authority.store.read_statement(usize::MAX);
    let store = store::Service::new(reads.client().clone());
    let h = Harness::with_store(fixture, store, TitleMode::Local, "{}", None).await;
    (h, reads)
}

fn bodies(reads: &ReadStatement) -> usize {
    reads
        .usage()
        .tables
        .get(TranscriptBodyTable::NAME)
        .copied()
        .unwrap_or(0)
}

fn domain(value: &Value) -> JsonValue {
    parse_json(&value.to_string()).unwrap()
}

fn value(data: &JsonValue) -> Value {
    serde_json::from_str(&stringify_json(data)).unwrap()
}

async fn admit(h: &Harness, name: &str, text: &str) -> pending::Request {
    let request = pending::Request {
        id: session_message::Id::new(format!("msg_{name}")).unwrap(),
        session_id: h.context().session_id,
        input: session_pending::Message::decode(&domain(&json!({
            "type":"user", "delivery":"steer",
            "data":{"text":text,"metadata":{"inputOrigin":"direct"}}
        })))
        .unwrap(),
        event_id: ycoding_schema::event::Id::new(format!("evt_{name}")).unwrap(),
        created: h.clock.now(),
    };
    assert!(h.store.admit_input(request.clone()).await.unwrap().fresh);
    request
}

async fn promote(h: &Harness, name: &str, text: &str) -> pending::Request {
    let request = admit(h, name, text).await;
    assert_eq!(
        h.store
            .promote_steers(&request.session_id, h.clock.now())
            .await
            .unwrap(),
        1
    );
    request
}

async fn step(h: &Harness, name: &str) -> Context {
    let message = format!("msg_step_{name}");
    let mut context = Context::new("ses_tool", "test", &message, &format!("call_{name}")).unwrap();
    helper::publish(
        &h.store,
        &context.session_id,
        "session.step.started.1",
        domain(&json!({
            "sessionID":"ses_tool", "assistantMessageID":message, "agent":"test",
            "model":{"providerID":"openai","id":"gpt-reasoning"}
        })),
        h.clock.now(),
    )
    .await
    .unwrap();
    context.attribution = usage_attribution::entry(
        &h.fixture.authority.store.client(),
        context.session_id.as_lossless(),
    )
    .await
    .unwrap();
    assert!(context.attribution.anchor().is_some());
    context
}

async fn end(h: &Harness, context: &Context) {
    let message = &context.assistant().unwrap().message_id;
    let data = json!({
        "sessionID":"ses_tool", "assistantMessageID":message.as_lossless().as_str().unwrap(),
        "finish":"stop", "cost":0,"tokens":{"input":0,"output":0,"reasoning":0,"cache":{"read":0,"write":0}}
    });
    helper::publish(
        &h.store,
        &context.session_id,
        "session.step.ended.1",
        domain(&data),
        h.clock.now(),
    )
    .await
    .unwrap();
}

fn search(term: &str) -> Value {
    json!({"action":"history", "search":term})
}

fn detail(message: &str, offset: usize) -> Value {
    json!({"action":"history", "messageID":message, "offset":offset})
}

async fn invoke(
    h: &Harness,
    context: &Context,
    call: &str,
    name: &str,
    input: &Value,
) -> Settlement {
    let mut context = context.clone();
    set_call(&mut context, call);
    within(
        h.registry
            .materialize(&[])
            .invoke(name, domain(input), context),
    )
    .await
    .unwrap()
}

async fn direct(h: &Harness, context: &Context, call: &str, input: Value) -> Value {
    let result = invoke(h, context, call, "session_control", &input).await;
    checked(&result, call, &input).0
}

async fn progress(h: &Harness, ctx: &Context) -> Option<Progress> {
    h.store
        .history_progress(ctx.attribution.anchor().unwrap(), &ctx.agent)
        .await
        .unwrap()
}

fn checked(result: &Settlement, call: &str, input: &Value) -> (Value, usize) {
    let body = result
        .output
        .as_ref()
        .unwrap_or_else(|| panic!("{call}: {:?}", result.error));
    assert!(result.output_paths.is_empty());
    let encoded = stringify_json(
        &ObjectEncoder::new()
            .field("structured", &body.structured)
            .field("content", &body.content)
            .finish(),
    );
    let limit = if input.get("search").is_some() {
        SEARCH_BYTES
    } else {
        PAGE_BYTES
    };
    let delivered = result.result.to_text().to_utf8().unwrap();
    assert!(
        encoded.len() <= limit && delivered.len() <= limit,
        "{call}: {} encoded bytes, {} model bytes, limit {limit}",
        encoded.len(),
        delivered.len()
    );
    let response = value(&body.structured);
    assert_eq!(serde_json::from_str::<Value>(&delivered).unwrap(), response);
    assert_eq!(response["action"], "history");
    assert_eq!(response["sessionID"], "ses_tool");
    (response, encoded.len())
}

fn budget(result: &Value) {
    assert_eq!(result["stop"], "budget");
    for key in [
        "found",
        "text",
        "before",
        "next",
        "lookup",
        "messageID",
        "match",
    ] {
        assert!(result.get(key).is_none(), "unexpected {key} on budget stop");
    }
}

fn range(result: &Value, source: &str) -> (usize, usize) {
    assert_eq!(result["found"], true);
    let start = result["offset"].as_u64().unwrap() as usize;
    let part = result["text"].as_str().unwrap();
    assert!(!part.is_empty());
    let end = start + part.len();
    assert_eq!(source.get(start..end), Some(part));
    assert_eq!(result["total"], source.len());
    if end == source.len() {
        assert!(result.get("next").is_none());
    } else {
        assert_eq!(result["next"], end);
    }
    (start, end)
}

async fn seed(h: &Harness, rows: Vec<Message>) {
    h.fixture
        .authority
        .store
        .submit(move |tx| {
            for row in &rows {
                row.info()?;
                MessageTable::insert(tx, row)?;
                ycoding_store::session::reserve_sequence(tx, &row.session_id, row.seq)?;
            }
            Ok(())
        })
        .unwrap()
        .await
        .unwrap();
}

fn message(seq: i64, kind: &str, data: Value) -> Message {
    Message {
        session_id: "ses_tool".into(),
        id: format!("msg_row_{seq}").into(),
        type_: kind.into(),
        data: domain(&data),
        seq,
        time_created: seq,
        time_updated: seq,
    }
}

#[compio::test]
async fn newest_exact_match_and_older_cursor_fit_the_encoded_search_limit() {
    let (h, reads) = measured().await;
    let needle = "กำหนด👩‍💻".repeat(18);
    let side = "ก้🧑‍🔬\n\t\"\\".repeat(480);
    let latest = format!("{side}corrected: {needle}{side}");
    let older = format!("earlier: {needle}");
    h.prompt(&older, "old").await;
    h.prompt(&latest, "correction").await;
    promote(&h, "request", ORDINARY).await;
    let ctx = step(&h, "one").await;
    let initial = bodies(&reads);
    let hit = direct(&h, &ctx, "call_latest", search(&needle)).await;
    let (start, end) = range(&hit, &latest);
    let at = latest.find(&needle).unwrap();
    assert!(start > 0 && start <= at && at + needle.len() <= end && end < latest.len());
    assert_eq!(hit["match"], at);
    assert_eq!(hit["messageID"], "msg_correction");
    assert_eq!(hit["before"], "msg_correction");
    assert_eq!(hit["role"], "user");
    assert!(hit["created"].as_i64().unwrap() > 0);
    let mut query = search(&needle);
    query["before"] = hit["before"].clone();
    let old = direct(&h, &ctx, "call_older", query).await;
    assert_eq!(old["messageID"], "msg_old");
    assert_eq!(old["before"], "msg_old");
    assert_eq!(old["match"], "earlier: ".len());
    assert_eq!(old["text"], older);
    assert_eq!(bodies(&reads) - initial, 3);
    let stop = direct(&h, &ctx, "call_limit", detail("msg_correction", end)).await;
    budget(&stop);
    assert!(
        stop["reason"]
            .as_str()
            .is_some_and(|reason| !reason.is_empty())
    );
    end_step_and_close(h, &ctx).await;
}

async fn end_step_and_close(h: Harness, context: &Context) {
    end(&h, context).await;
    assert!(h.server.seen.lock().unwrap().is_empty());
    h.close().await;
}

#[compio::test]
async fn explicit_detail_pages_reassemble_escaped_thai_and_emoji_without_gaps() {
    let (h, _) = measured().await;
    let source = "ก้👩‍💻\t\n\"\\\u{1}".repeat(1024);
    h.prompt(&source, "story").await;
    promote(&h, "request", EXPLICIT).await;
    let ctx = step(&h, "one").await;
    let mut joined = String::new();
    let mut pages = 0;
    while joined.len() < source.len() {
        let page = direct(
            &h,
            &ctx,
            &format!("call_page_{pages}"),
            detail("msg_story", joined.len()),
        )
        .await;
        let (start, end) = range(&page, &source);
        assert_eq!(page["messageID"], "msg_story");
        assert!(page.get("match").is_none() && page.get("before").is_none());
        assert_eq!(start, joined.len());
        assert!(!source[..end].ends_with(['ก', '👩', '\u{200d}']));
        joined.push_str(page["text"].as_str().unwrap());
        pages += 1;
    }
    assert!(pages > 2);
    assert_eq!(joined, source);
    let trace = progress(&h, &ctx).await.unwrap();
    assert!(trace.explicit);
    assert_eq!(trace.first, Decision::Detail);
    assert_eq!(trace.missing_ranges + 1, pages);
    assert_eq!(trace.scans, pages);
    assert_eq!(trace.facts, pages);
    assert_eq!(trace.next, Next::UseEvidence);
    end_step_and_close(h, &ctx).await;
}

#[compio::test]
async fn one_promoted_request_shares_work_across_steps_retries_and_new_programs() {
    let (h, reads) = measured().await;
    h.prompt("source-one source-two source-three", "source")
        .await;
    let first = promote(&h, "request", "Do not read the full session history.").await;
    let ctx = step(&h, "one").await;
    let before = bodies(&reads);
    let one = direct(&h, &ctx, "call_one", search("source-one")).await;
    assert_eq!(one["messageID"], "msg_source");
    assert_eq!(bodies(&reads) - before, 2);
    end(&h, &ctx).await;
    assert!(!h.store.admit_input(first).await.unwrap().fresh);
    let ctx = step(&h, "two").await;
    let nested = invoke(
        &h,
        &ctx,
        "call_two",
        "execute",
        &json!({
            "code":"return await tools.session_control({action:'history',search:'source-two'})"
        }),
    )
    .await;
    let result = value(output(&nested));
    assert_eq!(
        result["toolCalls"][0]["structured"]["messageID"],
        "msg_source"
    );
    let spent = bodies(&reads);
    assert_eq!(spent - before, 5);
    let trace = progress(&h, &ctx).await.unwrap();
    assert!(!trace.explicit);
    assert_eq!((trace.attempts, trace.scans), (2, 2));
    let previous = ctx.clone();
    end(&h, &ctx).await;
    helper::publish(
        &h.store,
        &ctx.session_id,
        "session.synthetic.1",
        domain(&json!({
            "sessionID":"ses_tool", "text":EXPLICIT
        })),
        h.clock.now(),
    )
    .await
    .unwrap();
    let ctx = step(&h, "synthetic").await;
    admit(&h, "pending", ORDINARY).await;
    let stopped = direct(&h, &ctx, "call_three", search("source-three")).await;
    budget(&stopped);
    let regenerated = invoke(
        &h,
        &ctx,
        "call_four",
        "execute",
        &json!({
            "code":"return await tools.session_control({action:'history',messageID:'msg_source'})"
        }),
    )
    .await;
    budget(&value(output(&regenerated))["toolCalls"][0]["structured"]);
    assert_eq!(bodies(&reads), spent);
    end(&h, &ctx).await;
    assert_eq!(
        h.store
            .promote_steers(&ctx.session_id, h.clock.now())
            .await
            .unwrap(),
        1
    );
    let ctx = step(&h, "three").await;
    assert_eq!(progress(&h, &previous).await, None);
    let recovered = direct(&h, &ctx, "call_five", search("source-three")).await;
    assert_eq!(recovered["messageID"], "msg_source");
    assert_eq!(recovered["lookup"], "scan");
    assert!(bodies(&reads) > spent);
    end_step_and_close(h, &ctx).await;
}

async fn discovery() -> (Harness, ReadStatement, Context, Vec<Value>) {
    let (h, reads) = measured().await;
    h.prompt("gpt-previous with Astra previous", "older").await;
    h.prompt("gpt-new with Astra current", "newer").await;
    h.prompt("podman instruction B", "second").await;
    h.prompt("modify instruction A", "first").await;
    promote(&h, "request", ORDINARY).await;
    let ctx = step(&h, "forced").await;
    let terms = [
        "modify",
        "podman",
        "virtual",
        "Linux",
        "linux",
        "guest",
        "gpt-",
        "subagent",
        "Astra",
        "Helium",
        "only use",
        "packag",
        "release from local only",
        "bro we release",
        "deployment",
        "credential",
    ];
    let mut inputs = terms.map(search).to_vec();
    for term in ["gpt-", "Astra"] {
        inputs.push(json!({"action":"history","search":term,"before":"msg_newer"}));
    }
    (h, reads, ctx, inputs)
}

#[compio::test]
async fn direct_discovery_spends_two_scans_then_stops_even_for_older_cursors() {
    let (h, reads, ctx, inputs) = discovery().await;
    let before = bodies(&reads);
    let mut responses = Vec::new();
    let mut encoded = 0;
    for (index, input) in inputs.iter().enumerate() {
        let id = format!("call_direct_{index}");
        let result = invoke(&h, &ctx, &id, "session_control", input).await;
        let (response, bytes) = checked(&result, &id, input);
        encoded += bytes;
        responses.push(response);
    }
    let decoded = bodies(&reads) - before;
    eprintln!(
        "history direct: attempts={}, prepared bodies={decoded}, encoded bytes={encoded}",
        responses.len()
    );
    assert_eq!(responses.len(), 18);
    assert_eq!(responses[0]["messageID"], "msg_first");
    assert_eq!(responses[1]["messageID"], "msg_second");
    assert_eq!(decoded, 5);
    assert!(encoded <= PAGE_BYTES);
    assert_eq!(responses[0]["lookup"], "scan");
    assert_eq!(responses[1]["lookup"], "scan");
    for receipt in &responses[2..] {
        budget(receipt);
    }
    assert_eq!(
        responses
            .iter()
            .filter(|reply| reply.get("reason").is_some())
            .count(),
        1
    );
    end_step_and_close(h, &ctx).await;
}

#[compio::test]
async fn forced_discovery_settles_all_eighteen_nested_attempts_with_only_two_scans() {
    let (h, reads, mut ctx, inputs) = discovery().await;
    let progress = Arc::new(Mutex::new(Vec::new()));
    let updates = progress.clone();
    ctx.progress = Some(Arc::new(move |update| {
        updates.lock().unwrap().push(stringify_json(
            &ObjectEncoder::new()
                .field("structured", &update.structured)
                .field("content", &update.content)
                .finish(),
        ));
        Box::pin(async {})
    }));
    let before = bodies(&reads);
    let code = format!(
        "const replies=[]; for (const input of {}) replies.push(await tools.session_control(input)); return replies",
        json!(inputs)
    );
    let result = invoke(&h, &ctx, "call_discovery", "execute", &json!({"code":code})).await;
    let audit = value(output(&result));
    let calls = audit["toolCalls"].as_array().unwrap();
    assert_eq!(calls.len(), 18);
    let mut unique = BTreeSet::new();
    let mut ids = BTreeSet::new();
    for (index, call) in calls.iter().enumerate() {
        assert_eq!(call["tool"], "session_control");
        assert_eq!(call["index"], index);
        assert!(ids.insert(call["id"].as_str().unwrap()));
        assert_eq!(call["status"], "completed");
        assert_eq!(call["input"], inputs[index]);
        unique.insert(call["input"]["search"].as_str().unwrap().to_lowercase());
    }
    assert_eq!(unique.len(), 15);
    let delivered = result.result.to_text().to_utf8().unwrap();
    let model: Vec<Value> = serde_json::from_str(&delivered).unwrap();
    assert_eq!(model.len(), 18);
    assert_eq!(model[0]["text"], "modify instruction A");
    assert_eq!(model[1]["text"], "podman instruction B");
    let decoded = bodies(&reads) - before;
    let progress = progress.lock().unwrap().clone();
    let progress_bytes = progress.iter().map(String::len).sum::<usize>();
    eprintln!(
        "history forced: attempts={}, normalized={}, prepared bodies={decoded}, model bytes={}, progress bytes={progress_bytes}, audit bytes={}",
        calls.len(),
        unique.len(),
        delivered.len(),
        stringify_json(output(&result)).len()
    );
    assert_eq!(
        decoded, 5,
        "two searches: request + first, then request + first + second"
    );
    assert!(delivered.len() <= PAGE_BYTES);
    for (index, (response, call)) in model.iter().zip(calls).enumerate() {
        assert_eq!(response, &call["structured"]);
        assert!(stringify_json(&domain(response)).len() <= SEARCH_BYTES);
        if index < 2 {
            assert_eq!(response["lookup"], "scan");
        } else {
            budget(response);
            assert_eq!(response.get("reason").is_some(), index == 2);
        }
    }
    assert!(!progress.is_empty());
    for update in progress {
        assert!(!update.contains("instruction A") && !update.contains("instruction B"));
        let update: Value = serde_json::from_str(&update).unwrap();
        for call in update["structured"]["toolCalls"].as_array().unwrap() {
            assert!(
                ycoding_schema::tool_invocation::Settled::decode(&domain(call)).is_err(),
                "a compact progress entry must never shadow the durable invocation"
            );
        }
    }
    end_step_and_close(h, &ctx).await;
}

fn reused(scan: &Value, replay: &Value) {
    assert_eq!(scan["lookup"], "scan");
    assert_eq!(replay["lookup"], "reused");
    assert!(replay.get("text").is_none() && replay.get("stop").is_none());
    for key in [
        "found",
        "messageID",
        "before",
        "match",
        "offset",
        "next",
        "total",
    ] {
        assert_eq!(replay.get(key), scan.get(key), "reused {key}");
    }
}

#[compio::test]
async fn parallel_case_duplicates_share_one_scan_but_a_new_before_spends_another() {
    let (h, reads) = measured().await;
    h.prompt("Linux earlier", "old").await;
    h.prompt("Linux corrected", "corrected").await;
    promote(&h, "request", ORDINARY).await;
    let ctx = step(&h, "one").await;
    let before = bodies(&reads);
    let program = json!({"code":"return await Promise.all([tools.session_control({action:'history',search:'Linux'}),tools.session_control({action:'history',search:'linux'})])"});
    let result = invoke(&h, &ctx, "call_pair", "execute", &program).await;
    let calls = value(output(&result));
    let calls = calls["toolCalls"].as_array().unwrap();
    assert_eq!(calls.len(), 2);
    let replies: Vec<Value> =
        serde_json::from_str(&result.result.to_text().to_utf8().unwrap()).unwrap();
    assert_eq!(replies.len(), 2);
    assert_eq!(bodies(&reads) - before, 2);
    let scan = replies
        .iter()
        .position(|reply| reply["lookup"] == "scan")
        .unwrap();
    assert_eq!(replies[scan]["messageID"], "msg_corrected");
    assert_eq!(replies[scan]["text"], "Linux corrected");
    reused(&replies[scan], &replies[1 - scan]);
    let again = direct(&h, &ctx, "call_repeat", search("  LiNuX\t")).await;
    reused(&replies[scan], &again);
    assert_eq!(bodies(&reads) - before, 2);
    let mut earlier = search("linux");
    earlier["before"] = again["before"].clone();
    let old = direct(&h, &ctx, "call_cursor", earlier).await;
    assert_eq!(old["lookup"], "scan");
    assert_eq!(old["text"], "Linux earlier");
    assert_eq!(old["messageID"], "msg_old");
    assert_eq!(bodies(&reads) - before, 3);
    end_step_and_close(h, &ctx).await;
}

#[compio::test]
async fn racing_distinct_searches_reserve_at_most_two_scans_before_dispatch() {
    let (h, reads) = measured().await;
    h.prompt("orchid fairway lighthouse cobalt", "facts").await;
    promote(&h, "request", ORDINARY).await;
    let ctx = step(&h, "one").await;
    let initial = bodies(&reads);
    let replies = futures_util::future::join_all(
        ["orchid", "fairway", "lighthouse", "cobalt"]
            .map(|term| direct(&h, &ctx, term, search(term))),
    )
    .await;
    assert_eq!(bodies(&reads) - initial, 4);
    let mut hits = 0;
    let mut reasons = 0;
    for reply in replies {
        if reply["lookup"] == "scan" {
            assert_eq!(reply["messageID"], "msg_facts");
            hits += 1;
        } else {
            budget(&reply);
            reasons += usize::from(reply.get("reason").is_some());
        }
    }
    assert_eq!((hits, reasons), (2, 1));
    end_step_and_close(h, &ctx).await;
}

#[compio::test]
async fn cancellation_denial_and_untrusted_exemptions_never_deliver_or_spend_evidence() {
    use ycoding_core::tools::{materialization::Error, registry::Failure};
    let (h, reads) = measured().await;
    h.prompt("amber fact 714", "source").await;
    promote(&h, "request", ORDINARY).await;
    let ctx = step(&h, "one").await;
    let initial = bodies(&reads);
    for field in ["explicit", "deep", "budget", "sessionID"] {
        let mut forged = search("amber");
        forged[field] = match field {
            "sessionID" => json!("ses_other"),
            "budget" => json!(8),
            _ => json!(true),
        };
        let refused = invoke(&h, &ctx, field, "session_control", &forged).await;
        assert!(refused.output.is_none());
        assert!(matches!(refused.result, llm::ToolResultValue::Error(_)));
    }
    let cancel = async |term: &str| {
        let mut cancelled = ctx.clone();
        cancelled.cancellation = Cancellation::default();
        cancelled.cancellation.cancel();
        let result = h
            .registry
            .materialize(&[])
            .invoke("session_control", domain(&search(term)), cancelled)
            .await;
        assert!(matches!(result, Err(Error::Execution(Failure::Cancelled))));
    };
    cancel("amber").await;
    assert_eq!(bodies(&reads), initial);
    assert_eq!(progress(&h, &ctx).await, None);
    let hit = direct(&h, &ctx, "call_retry", search("amber")).await;
    assert_eq!(hit["text"], "amber fact 714");
    cancel("AMBER").await;
    h.fixture.deny("session_control", "history");
    let denied = invoke(&h, &ctx, "call_denied", "session_control", &search("amber")).await;
    assert!(denied.output.is_none());
    assert!(matches!(denied.result, llm::ToolResultValue::Error(_)));
    let program =
        json!({"code":"return await tools.session_control({action:'history', search:'AMBER'})"});
    let nested = invoke(&h, &ctx, "call_nested_denied", "execute", &program).await;
    let audit = value(output(&nested));
    assert_eq!(audit["error"], true);
    assert_eq!(audit["toolCalls"][0]["status"], "error");
    assert!(audit["toolCalls"][0].get("structured").is_none());
    for refused in [&denied, &nested] {
        assert!(!refused.result.to_text().to_utf8().unwrap().contains("714"));
    }
    assert_eq!(bodies(&reads) - initial, 2);
    h.fixture.authority.rules.lock().unwrap().pop();
    let allowed = progress(&h, &ctx).await.unwrap();
    assert_eq!((allowed.attempts, allowed.facts), (1, 1));
    let retry = direct(&h, &ctx, "call_restored", search("AMBER")).await;
    assert_eq!(bodies(&reads) - initial, 2);
    reused(&hit, &retry);
    let other = direct(&h, &ctx, "call_other", search("714")).await;
    assert_eq!(other["messageID"], "msg_source");
    assert_eq!(bodies(&reads) - initial, 4);
    end_step_and_close(h, &ctx).await;
}

#[compio::test]
async fn source_replacement_invalidates_hits_and_misses_without_refunding_the_first_scan() {
    for original in ["no matching word", "sigma original"] {
        let (h, reads) = measured().await;
        h.prompt(original, "editable").await;
        promote(&h, "request", ORDINARY).await;
        let ctx = step(&h, "one").await;
        let before = bodies(&reads);
        let first = direct(&h, &ctx, "call_before", search("SIGMA")).await;
        assert_eq!(first["found"], original.contains("sigma"));
        if first["found"] == false {
            assert!(first.get("before").is_none() && first.get("text").is_none());
        } else {
            assert_eq!(first["text"], original);
        }
        let replay = direct(&h, &ctx, "call_same", search(" sigma ")).await;
        assert_eq!(bodies(&reads) - before, 2);
        reused(&first, &replay);
        let trace = progress(&h, &ctx).await.unwrap();
        assert_eq!((trace.attempts, trace.scans, trace.reuses), (2, 1, 1));
        assert_eq!(trace.facts, u32::from(original.contains("sigma")));
        h.fixture
            .authority
            .store
            .submit(|tx| {
                let key = tuple_key(&[KeyPart::String(&"msg_editable".into())]);
                let mut row = tx.get::<MessageTable>(&key)?.unwrap();
                let JsonValue::Object(data) = &mut row.data else {
                    panic!("expected a user message")
                };
                data.insert("text".into(), JsonValue::String("sigma replacement".into()));
                MessageTable::put(tx, &row)
            })
            .unwrap()
            .await
            .unwrap();
        assert_eq!(progress(&h, &ctx).await, None);
        let changed = direct(&h, &ctx, "call_changed", search("sigma")).await;
        assert_eq!(changed["text"], "sigma replacement");
        assert_eq!(changed["messageID"], "msg_editable");
        assert_eq!(changed["lookup"], "scan");
        let fresh = progress(&h, &ctx).await.unwrap();
        assert_eq!((fresh.attempts, fresh.scans, fresh.reuses), (3, 2, 1));
        assert_eq!((fresh.facts, fresh.revalidations), (1, 1));
        budget(&direct(&h, &ctx, "call_limit", search("another")).await);
        assert_eq!(bodies(&reads) - before, 4);
        end_step_and_close(h, &ctx).await;
    }
}

#[compio::test]
async fn unfinished_search_continues_to_a_pre_compaction_fact_instead_of_caching_a_miss() {
    let (h, reads) = measured().await;
    let rows = (1..=2049)
        .map(|seq| match seq {
            1 => message(
                1,
                "user",
                json!({"time":{"created":1},"text":"before checkpoint: marigold"}),
            ),
            2 => message(
                2,
                "compaction",
                json!({
                    "status":"completed", "reason":"manual", "summary":"checkpoint",
                    "recent":"", "time":{"created":2}
                }),
            ),
            _ => message(
                seq,
                "synthetic",
                json!({"time":{"created":seq},"text":"unrelated notice"}),
            ),
        })
        .collect();
    seed(&h, rows).await;
    promote(&h, "request", ORDINARY).await;
    let ctx = step(&h, "one").await;
    let before = bodies(&reads);
    let page = direct(&h, &ctx, "call_before", search("marigold")).await;
    assert_eq!(progress(&h, &ctx).await.unwrap().next, Next::ContinueSearch);
    assert_eq!(page["found"], false);
    let cursor = page["before"].as_str().unwrap();
    assert!(!cursor.is_empty());
    assert!(page.get("text").is_none() && page.get("stop").is_none());
    let count = bodies(&reads) - before;
    assert_eq!(count, 2048);
    let mut next = search("marigold");
    next["before"] = json!(cursor);
    let hit = direct(&h, &ctx, "call_continue", next).await;
    assert_eq!(
        progress(&h, &ctx).await.unwrap().last,
        Decision::ContinueSearch
    );
    assert_eq!(hit["messageID"], "msg_row_1");
    assert_eq!(hit["before"], "msg_row_1");
    assert_eq!(hit["text"], "before checkpoint: marigold");
    assert_eq!(bodies(&reads) - before, 2050);
    budget(&direct(&h, &ctx, "call_limit", search("absent")).await);
    assert_eq!(bodies(&reads) - before, 2050);
    end_step_and_close(h, &ctx).await;
}

#[compio::test]
async fn history_never_retrieves_nested_search_output_reasoning_or_runtime_only_text() {
    let (h, _) = measured().await;
    let code = "return await tools.session_control({action:'history',search:'private-marker'})";
    let assistant = json!({
        "agent":"test", "model":{"providerID":"openai","id":"gpt-reasoning"},
        "time":{"created":1,"completed":2},
        "content":[
            {"type":"text", "text":"visible reply"},
            {"type":"reasoning", "text":"private-marker thought"},
            {"type":"tool", "id":"call_inner", "name":"session_control", "time":{"created":1},
             "state":{"status":"completed", "input":search("private-marker"), "structured":{},
                      "content":[{"type":"text", "text":"private-marker prior lookup"}]}},
            {"type":"tool", "id":"call_outer", "name":"execute", "time":{"created":1},
             "state":{"status":"completed", "input":{"code":code},
                      "structured":{"toolCalls":[{"tool":"session_control", "name":"session_control",
                          "status":"completed", "input":search("private-marker"),
                          "structured":{"action":"history", "found":true, "text":"private-marker result"}}]},
                      "content":[{"type":"text", "text":"private-marker nested lookup"}]}},
            {"type":"text", "text":"visible conclusion"}
        ]
    });
    seed(&h, vec![
        message(1, "assistant", assistant),
        message(2, "system", json!({"time":{"created":2},"text":"private-marker system"})),
        message(3, "skill", json!({"time":{"created":3},"skill":"example", "name":"Example", "text":"private-marker skill"})),
        message(4, "synthetic", json!({"time":{"created":4},"text":"private-marker notice"})),
    ]).await;
    promote(&h, "request", EXPLICIT).await;
    let ctx = step(&h, "private").await;
    let miss = direct(&h, &ctx, "call_search", search("private-marker")).await;
    assert_eq!(miss["found"], false);
    assert!(miss.get("before").is_none() && miss.get("text").is_none());
    let earlier = direct(&h, &ctx, "call_read", detail("msg_row_1", 0)).await;
    assert_eq!(earlier["text"], "visible reply\n\nvisible conclusion");
    assert_eq!(earlier["role"], "assistant");
    for id in ["msg_row_2", "msg_row_3", "msg_row_4", "msg_step_private"] {
        let result = invoke(&h, &ctx, id, "session_control", &detail(id, 0)).await;
        assert!(result.output.is_none() && result.error.is_some());
        assert!(
            !result
                .result
                .to_text()
                .to_utf8()
                .unwrap()
                .contains("private-marker")
        );
    }
    end_step_and_close(h, &ctx).await;
}

#[compio::test]
async fn deletion_and_staged_revert_discard_cached_hits() {
    for delete in [true, false] {
        let (h, reads) = measured().await;
        h.prompt("saffron earlier", "old").await;
        let latest = promote(&h, "new", "saffron correction").await;
        promote(&h, "request", ORDINARY).await;
        let ctx = step(&h, "one").await;
        let first = direct(&h, &ctx, "call_current", search("saffron")).await;
        assert_eq!(first["messageID"], "msg_new");
        if delete {
            h.store
                .delete_message(&ctx.session_id, &latest.id, h.clock.now())
                .await
                .unwrap();
        } else {
            let data = json!({"sessionID":"ses_tool", "revert":{"messageID":"msg_new"}});
            helper::publish(
                &h.store,
                &ctx.session_id,
                "session.revert.staged.1",
                domain(&data),
                h.clock.now(),
            )
            .await
            .unwrap();
        }
        let before = bodies(&reads);
        let corrected = direct(&h, &ctx, "call_after", search("saffron")).await;
        assert_eq!(corrected["text"], "saffron earlier");
        assert_eq!(corrected["messageID"], "msg_old");
        assert!(bodies(&reads) > before);
        assert_eq!(corrected["lookup"], "scan");
        end_step_and_close(h, &ctx).await;
    }
}

#[compio::test]
async fn automatic_continuation_spends_the_second_lookup_and_shares_the_encoded_byte_limit() {
    let (h, reads) = measured().await;
    let source = format!("{}azimuth{}", "ก้🙂".repeat(180), "\t\n\\\"🪴".repeat(3000));
    h.prompt(&source, "pages").await;
    promote(&h, "request", ORDINARY).await;
    let ctx = step(&h, "one").await;
    let query = search("azimuth");
    let first = invoke(&h, &ctx, "call_search", "session_control", &query).await;
    let (snippet, bytes) = checked(&first, "call_search", &query);
    let (_, cursor) = range(&snippet, &source);
    assert!(snippet["text"].as_str().unwrap().contains("azimuth"));
    assert_eq!(snippet["next"], cursor);
    let request = detail("msg_pages", cursor);
    let page = invoke(&h, &ctx, "call_detail", "session_control", &request).await;
    let (part, more_bytes) = checked(&page, "call_detail", &request);
    let (start, next) = range(&part, &source);
    assert_eq!(start, cursor);
    assert_eq!(part["next"], next);
    assert!(
        bytes + more_bytes <= PAGE_BYTES,
        "{bytes} + {more_bytes} automatic bytes"
    );
    assert_eq!(part["lookup"], "scan");
    let spent = bodies(&reads);
    let stopped = direct(&h, &ctx, "call_more", detail("msg_pages", next)).await;
    budget(&stopped);
    assert_eq!(bodies(&reads), spent);
    end_step_and_close(h, &ctx).await;
}

#[compio::test]
async fn prepared_evidence_reuses_the_covered_prefix_and_reads_only_the_missing_range() {
    let (h, reads) = measured().await;
    let source = format!("azimuth{}", "ก้👩‍💻\t\n\"\\".repeat(600));
    h.prompt(&source, "pages").await;
    promote(&h, "request", ORDINARY).await;
    let ctx = step(&h, "one").await;
    let initial = bodies(&reads);
    assert_eq!(progress(&h, &ctx).await, None);
    let snippet = direct(&h, &ctx, "call_search", search("azimuth")).await;
    let (start, cursor) = range(&snippet, &source);
    assert_eq!(start, 0);
    assert_eq!(snippet["next"], cursor);
    let first = progress(&h, &ctx).await.unwrap();
    assert_eq!(
        (first.first, first.last),
        (Decision::Search, Decision::Search)
    );
    assert_eq!(first.next, Next::MissingRange);
    assert_eq!(
        (first.attempts, first.scans, first.reuses, first.facts),
        (1, 1, 0, 1)
    );
    assert_eq!(first.bytes, stringify_json(&domain(&snippet)).len() as u64);
    assert!(!format!("{first:?}").contains("azimuth"));
    let mut other = ctx.attribution.anchor().unwrap().clone();
    other.input_id = session_message::Id::new("msg_pages").unwrap();
    assert_eq!(
        h.store.history_progress(&other, &ctx.agent).await.unwrap(),
        None
    );
    assert_eq!(
        h.store
            .history_progress(ctx.attribution.anchor().unwrap(), &"other".into())
            .await
            .unwrap(),
        None
    );
    assert_eq!(bodies(&reads) - initial, 2);
    let covered = detail("msg_pages", start);
    let result = invoke(
        &h,
        &ctx,
        "call_covered",
        "execute",
        &json!({
            "code":format!("return await tools.session_control({covered})")
        }),
    )
    .await;
    let receipt: Value = serde_json::from_str(&result.result.to_text().to_utf8().unwrap()).unwrap();
    assert_eq!(
        receipt["lookup"], "reused",
        "the requested prefix was already returned"
    );
    assert_eq!(receipt["messageID"], "msg_pages");
    assert_eq!(receipt["offset"], start);
    assert_eq!(receipt["next"], cursor);
    assert!(receipt.get("match").is_none() && receipt.get("before").is_none());
    assert!(receipt.get("text").is_none());
    let reused = progress(&h, &ctx).await.unwrap();
    assert_eq!(reused.last, Decision::Reuse);
    assert_eq!(
        (reused.attempts, reused.scans, reused.reuses, reused.facts),
        (2, 1, 1, 1)
    );
    assert_eq!(
        reused.bytes,
        first.bytes + result.result.to_text().as_str().unwrap().len() as u64
    );
    assert_eq!(bodies(&reads) - initial, 2);
    let continuation = direct(&h, &ctx, "call_detail", detail("msg_pages", cursor)).await;
    assert_eq!(continuation["lookup"], "scan");
    assert_eq!(range(&continuation, &source).0, cursor);
    let used = progress(&h, &ctx).await.unwrap();
    assert_eq!(used.last, Decision::MissingRange);
    assert_eq!((used.scans, used.missing_ranges, used.facts), (2, 1, 2));
    budget(&direct(&h, &ctx, "call_after", search("absent")).await);
    end(&h, &ctx).await;
    let settled = progress(&h, &ctx).await.unwrap();
    assert_eq!((settled.last, settled.next), (Decision::Stop, Next::Stop));
    assert_eq!((settled.attempts, settled.stops, settled.facts), (4, 1, 2));
    assert!(h.server.seen.lock().unwrap().is_empty());
    h.close().await;
}

#[compio::test]
async fn prepared_evidence_does_not_credit_an_omitted_nested_result() {
    let (h, reads, ctx, inputs) = discovery().await;
    let initial = bodies(&reads);
    let program = json!({"code": format!("await tools.session_control({}); return 0", inputs[0])});
    let result = invoke(&h, &ctx, "call_omit", "execute", &program).await;
    let receipt = value(output(&result));
    assert_eq!(
        receipt["toolCalls"][0]["structured"]["text"],
        "modify instruction A"
    );
    assert_eq!(result.result.to_text().as_str(), Some("0"));
    let omitted = progress(&h, &ctx).await.unwrap();
    assert_eq!(
        (omitted.scans, omitted.omitted, omitted.facts, omitted.bytes),
        (1, 1, 0, 0)
    );
    assert_eq!(omitted.next, Next::Revalidate);
    assert_eq!(bodies(&reads) - initial, 2);
    let requested = direct(&h, &ctx, "call_missing", inputs[0].clone()).await;
    assert_eq!(
        requested["text"], "modify instruction A",
        "the nested audit is not delivered evidence"
    );
    assert_eq!(requested["lookup"], "scan");
    assert_eq!(bodies(&reads) - initial, 4);
    budget(&direct(&h, &ctx, "call_after", inputs[1].clone()).await);
    end_step_and_close(h, &ctx).await;
}

#[compio::test]
async fn configured_output_limits_keep_direct_and_nested_history_json_whole() {
    use ycoding_core::resources::tool_output_store::Store;
    let h = Harness::new(
        TitleMode::Local,
        r#"{"tool_output":{"max_bytes":512,"max_lines":1}}"#,
    )
    .await;
    let roots = Roots::development(&h.fixture.root).unwrap();
    let registry = Registry::new(
        Arc::new(Store::new(&roots)),
        Some(h.config.clone()),
        Default::default(),
        Arc::new(|left, right| left.cmp(right)),
    );
    let registration = registry
        .register(h.tools.clone().entries(), Options::direct())
        .unwrap();
    let source = format!("opal {}", "ก้👩‍💻\n\t\"\\".repeat(500));
    h.prompt(&source, "story").await;
    promote(&h, "request", ORDINARY).await;
    let mut ctx = step(&h, "limited").await;
    let query = search("opal");
    let tools = registry.materialize(&[]);
    let first = within(tools.invoke("session_control", domain(&query), ctx.clone()))
        .await
        .unwrap();
    let (snippet, _) = checked(&first, "call_limited", &query);
    let (start, cursor) = range(&snippet, &source);
    assert_eq!(start, 0);
    assert!(snippet["text"].as_str().unwrap().contains("opal"));
    assert_eq!(snippet["next"], cursor);
    set_call(&mut ctx, "call_more");
    let code = format!(
        "return await tools.session_control({})",
        detail("msg_story", cursor)
    );
    let next = within(tools.invoke("execute", domain(&json!({"code":code})), ctx.clone()))
        .await
        .unwrap();
    assert!(next.output_paths.is_empty());
    let page: Value = serde_json::from_str(&next.result.to_text().to_utf8().unwrap()).unwrap();
    assert_eq!(page, value(output(&next))["toolCalls"][0]["structured"]);
    assert_eq!(range(&page, &source).0, cursor);
    for result in [&first, &next] {
        let text = result.result.to_text().to_utf8().unwrap();
        assert!(text.len() <= 512 && text.lines().count() == 1);
    }
    assert!(!roots.data.join("tool-output").exists());
    drop((tools, registration, registry));
    end_step_and_close(h, &ctx).await;
}

#[compio::test]
async fn configured_output_budget_stops_do_not_fund_amplified_program_output() {
    let (h, reads) = measured().await;
    h.prompt("orchid", "source").await;
    promote(&h, "request", ORDINARY).await;
    let ctx = step(&h, "echo").await;
    let before = bodies(&reads);
    let code = "const a=await tools.session_control({action:'history',search:'orchid'}); for(let i=0;i<18;i++) await tools.session_control({action:'history',search:'missing'+i}); return a.text.repeat(500)";
    let result = invoke(&h, &ctx, "call_repeated", "execute", &json!({"code":code})).await;
    let audit = value(output(&result));
    let calls = audit["toolCalls"].as_array().unwrap();
    assert_eq!(calls.len(), 19);
    assert_eq!(calls[0]["structured"]["text"], "orchid");
    assert_eq!(calls[1]["structured"]["found"], false);
    for call in &calls[2..] {
        budget(&call["structured"]);
    }
    assert_eq!(bodies(&reads) - before, 4);
    let delivered = result.result.to_text().to_utf8().unwrap();
    assert!(
        !delivered.contains("orchid"),
        "amplification was not bounded"
    );
    budget(&serde_json::from_str(&delivered).unwrap());
    end_step_and_close(h, &ctx).await;
}

#[compio::test]
async fn a_committed_edit_fences_delivery_before_the_history_observer_runs() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let fixture = ToolFixture::new();
    let client = fixture.authority.store.client();
    let armed = Arc::new(AtomicBool::new(false));
    let trigger = armed.clone();
    let (committed, observed) = async_channel::bounded(1);
    let (release, resume) = std::sync::mpsc::channel();
    let resume = Mutex::new(resume);
    let gate = client.observe_projections(move |tables, _, _, _| {
        if tables.contains(&MessageTable::NAME) && trigger.swap(false, Ordering::AcqRel) {
            committed.try_send(()).unwrap();
            resume
                .lock()
                .unwrap()
                .recv_timeout(Duration::from_secs(10))
                .unwrap();
            return false;
        }
        true
    });
    let reads = Arc::new(fixture.authority.store.read_statement(usize::MAX));
    let store = store::Service::new(reads.client().clone());
    let h = Harness::with_store(fixture, store, TitleMode::Local, "{}", None).await;
    h.prompt("dahlia obsolete", "source").await;
    promote(&h, "request", ORDINARY).await;
    let mut ctx = step(&h, "during").await;
    let initial = bodies(&reads);
    let (sent, receipt) = async_channel::bounded(1);
    let started = AtomicBool::new(false);
    ctx.current = Some(Arc::new(move || {
        let edit = bodies(&reads) > initial && !started.swap(true, Ordering::AcqRel);
        let observed = observed.clone();
        if edit {
            armed.store(true, Ordering::Release);
            sent.try_send(
                client
                    .submit(|tx| {
                        let key = tuple_key(&[KeyPart::String(&"msg_source".into())]);
                        let mut row = tx.get::<MessageTable>(&key)?.unwrap();
                        let JsonValue::Object(fields) = &mut row.data else {
                            panic!("a user message")
                        };
                        fields.insert("text".into(), JsonValue::String("dahlia current".into()));
                        MessageTable::put(tx, &row)
                    })
                    .unwrap(),
            )
            .unwrap();
        }
        Box::pin(async move {
            if edit {
                observed.recv().await.unwrap();
            }
            Ok(())
        })
    }));
    let result = invoke(
        &h,
        &ctx,
        "call_edited",
        "session_control",
        &search("dahlia"),
    )
    .await;
    release.send(()).unwrap();
    receipt.try_recv().unwrap().await.unwrap();
    drop(gate);
    ctx.current = None;
    let retry = direct(&h, &ctx, "call_fresh", search("dahlia")).await;
    end_step_and_close(h, &ctx).await;
    assert!(
        result.output.is_none() && result.error.is_some(),
        "a stale read must fail before delivery"
    );
    assert!(
        !result
            .result
            .to_text()
            .to_utf8()
            .unwrap()
            .contains("obsolete")
    );
    assert_eq!(retry["text"], "dahlia current");
}
