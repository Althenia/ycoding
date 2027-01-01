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

fn messages(reads: &ReadStatement) -> usize {
    reads
        .usage()
        .tables
        .get(MessageTable::NAME)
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

#[track_caller]
fn budget(result: &Value) {
    assert_eq!(
        result.get("lookup"),
        None,
        "a stop is not a scan or a reuse"
    );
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
    for chunk in rows.chunks(2048) {
        let rows = chunk.to_vec();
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
    let continued = direct(&h, &ctx, "call_continue", detail("msg_correction", end)).await;
    assert_eq!(continued["lookup"], "scan");
    let (next_start, next_end) = range(&continued, &latest);
    assert_eq!(next_start, end);
    assert!(next_end > end);
    let stop = direct(&h, &ctx, "call_limit", search("unrelated")).await;
    budget(&stop);
    assert!(
        stop["reason"]
            .as_str()
            .is_some_and(|reason| !reason.is_empty())
    );
    assert_eq!(bodies(&reads) - initial, 3);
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

fn search_before(term: &str, before: &str) -> Value {
    json!({"action":"history", "search":term, "before":before})
}

fn compaction_rows(count: i64, first: Value) -> Vec<Message> {
    (1..=count)
        .map(|seq| match seq {
            1 => message(1, "user", first.clone()),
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
        .collect()
}

#[compio::test]
async fn qualifying_exact_next_third_recovers_missing_command_across_compaction() {
    let (h, reads) = measured().await;
    let tail = "final-command: deploy-from-tag-99";
    let source = format!(
        "before checkpoint: marigold {}{tail}",
        "filler ".repeat(160)
    );
    seed(
        &h,
        compaction_rows(2049, json!({"time":{"created":1},"text":source})),
    )
    .await;
    promote(&h, "request", ORDINARY).await;
    let ctx = step(&h, "one").await;
    let before = bodies(&reads);
    let page = direct(&h, &ctx, "call_one", search("marigold")).await;
    assert_eq!(page["found"], false);
    assert_eq!(progress(&h, &ctx).await.unwrap().next, Next::ContinueSearch);
    let cursor = page["before"].as_str().unwrap().to_owned();
    assert_eq!(bodies(&reads) - before, 2048);

    let hit = direct(&h, &ctx, "call_two", search_before("marigold", &cursor)).await;
    assert_eq!(hit["lookup"], "scan");
    assert_eq!(hit["messageID"], "msg_row_1");
    let (start, end) = range(&hit, &source);
    assert_eq!(start, 0);
    assert!(end < source.len());
    assert!(!hit["text"].as_str().unwrap().contains(tail));
    assert_eq!(bodies(&reads) - before, 2050);
    assert_eq!(progress(&h, &ctx).await.unwrap().next, Next::MissingRange);

    let more = direct(&h, &ctx, "call_three", detail("msg_row_1", end)).await;
    assert_eq!(more["lookup"], "scan");
    assert_eq!(more["messageID"], "msg_row_1");
    assert_eq!(range(&more, &source), (end, source.len()));
    assert!(more["text"].as_str().unwrap().contains(tail));
    assert!(more.get("next").is_none());
    let trace = progress(&h, &ctx).await.unwrap();
    assert_eq!(trace.last, Decision::MissingRange);
    assert_eq!(trace.next, Next::UseEvidence);
    assert_eq!(
        (
            trace.attempts,
            trace.scans,
            trace.missing_ranges,
            trace.facts
        ),
        (3, 3, 1, 2)
    );

    let stop = direct(&h, &ctx, "call_four", search("absent")).await;
    budget(&stop);
    assert!(
        stop["reason"]
            .as_str()
            .is_some_and(|reason| !reason.is_empty())
    );
    assert_eq!(bodies(&reads) - before, 2050);
    end_step_and_close(h, &ctx).await;
}

#[compio::test]
async fn exhausted_byte_budget_on_second_call_denies_third_exact_next_without_scanning() {
    let (h, reads) = measured().await;
    let source = format!("topaz {}", "word ".repeat(2000));
    h.prompt(&source, "long").await;
    promote(&h, "request", ORDINARY).await;
    let ctx = step(&h, "one").await;
    let before = bodies(&reads);

    let first = direct(&h, &ctx, "call_one", search("topaz")).await;
    let (start1, end1) = range(&first, &source);
    assert_eq!(start1, 0);
    assert!(end1 < source.len());
    assert_eq!(bodies(&reads) - before, 2);

    let second = direct(&h, &ctx, "call_two", detail("msg_long", end1)).await;
    assert_eq!(second["lookup"], "scan");
    let (start2, end2) = range(&second, &source);
    assert_eq!(start2, end1);
    assert!(end2 > end1 && end2 < source.len());
    assert_eq!(second["next"], end2);
    assert_eq!(second["continuation"], "exhausted");
    assert!(second.get("stop").is_none());
    assert_eq!(progress(&h, &ctx).await.unwrap().next, Next::Stop);

    let stop = direct(&h, &ctx, "call_three", detail("msg_long", end2)).await;
    budget(&stop);
    assert!(
        stop["reason"]
            .as_str()
            .is_some_and(|reason| !reason.is_empty())
    );
    assert_eq!(bodies(&reads) - before, 2);
    let trace = progress(&h, &ctx).await.unwrap();
    assert_eq!((trace.last, trace.next), (Decision::Stop, Next::Stop));
    assert_eq!(
        (
            trace.attempts,
            trace.scans,
            trace.missing_ranges,
            trace.stops
        ),
        (3, 2, 1, 1)
    );
    end_step_and_close(h, &ctx).await;
}

#[compio::test]
async fn fourth_read_uses_remaining_headroom_and_fifth_fresh_read_stops() {
    let (h, reads) = measured().await;
    let source = format!("archive anchor: celadon {}", "note ".repeat(600));
    seed(
        &h,
        compaction_rows(4097, json!({"time":{"created":1},"text":source})),
    )
    .await;
    promote(&h, "request", ORDINARY).await;
    let ctx = step(&h, "one").await;
    let before = bodies(&reads);

    let page1 = direct(&h, &ctx, "call_one", search("celadon")).await;
    assert_eq!(page1["found"], false);
    assert!(page1.get("continuation").is_none());
    let c1 = page1["before"].as_str().unwrap().to_owned();
    assert_eq!(bodies(&reads) - before, 2048);

    let page2 = direct(&h, &ctx, "call_two", search_before("celadon", &c1)).await;
    assert_eq!(page2["found"], false);
    assert!(page2.get("continuation").is_none());
    let c2 = page2["before"].as_str().unwrap().to_owned();
    assert_eq!(bodies(&reads) - before, 4096);

    let hit = direct(&h, &ctx, "call_three", search_before(" CELADON ", &c2)).await;
    assert_eq!(hit["lookup"], "scan");
    assert_eq!(hit["messageID"], "msg_row_1");
    assert!(hit.get("continuation").is_none());
    let (start1, end1) = range(&hit, &source);
    assert_eq!(start1, 0);
    assert!(end1 < source.len());
    assert_eq!(bodies(&reads) - before, 4098);

    let fourth = direct(&h, &ctx, "call_four", detail("msg_row_1", end1)).await;
    assert_eq!(fourth["lookup"], "scan");
    let (start2, end2) = range(&fourth, &source);
    assert_eq!(start2, end1);
    assert!(end2 > end1 && end2 < source.len());
    assert_eq!(fourth["next"], end2);
    assert_eq!(fourth["continuation"], "exhausted");
    assert!(fourth.get("stop").is_none());
    let at_four = progress(&h, &ctx).await.unwrap();
    assert_eq!(at_four.last, Decision::MissingRange);
    assert_eq!(at_four.next, Next::Stop);
    assert_eq!(
        (
            at_four.attempts,
            at_four.scans,
            at_four.missing_ranges,
            at_four.facts
        ),
        (4, 4, 1, 2)
    );

    let stop = direct(&h, &ctx, "call_five", detail("msg_row_1", end2)).await;
    budget(&stop);
    assert!(
        stop["reason"]
            .as_str()
            .is_some_and(|reason| !reason.is_empty())
    );
    assert_eq!(bodies(&reads) - before, 4098);

    let replay = direct(&h, &ctx, "call_reuse", detail("msg_row_1", end1)).await;
    reused(&fourth, &replay);
    assert_eq!(replay["continuation"], "exhausted");
    assert_eq!(bodies(&reads) - before, 4098);
    let settled = progress(&h, &ctx).await.unwrap();
    assert_eq!(
        (
            settled.attempts,
            settled.scans,
            settled.reuses,
            settled.stops
        ),
        (6, 4, 1, 1)
    );
    end_step_and_close(h, &ctx).await;
}

#[compio::test]
async fn broad_continuation_requires_exact_unfinished_cursor_same_term_and_allows_at_most_one_extra_scan()
 {
    let (h, reads) = measured().await;
    h.prompt("amber earlier", "old").await;
    h.prompt("amber latest", "latest").await;
    h.prompt("other fact", "other").await;
    promote(&h, "request", ORDINARY).await;
    let ctx = step(&h, "one").await;
    let hit = direct(&h, &ctx, "call_hit", search("amber")).await;
    assert_eq!(hit["found"], true);
    assert_eq!(hit["before"], "msg_latest");
    let second = direct(&h, &ctx, "call_other", search("other fact")).await;
    assert_eq!(second["messageID"], "msg_other");
    let spent = bodies(&reads);
    let from_hit = direct(
        &h,
        &ctx,
        "call_hit_before",
        search_before("amber", "msg_latest"),
    )
    .await;
    budget(&from_hit);
    assert!(
        from_hit["reason"]
            .as_str()
            .is_some_and(|reason| !reason.is_empty())
    );
    assert_eq!(bodies(&reads), spent);
    end_step_and_close(h, &ctx).await;

    let (h, reads) = measured().await;
    seed(
        &h,
        compaction_rows(
            6145,
            json!({"time":{"created":1},"text":"deepest anchor: vermilion"}),
        ),
    )
    .await;
    promote(&h, "request", ORDINARY).await;
    let ctx = step(&h, "one").await;
    let before = bodies(&reads);

    let page1 = direct(&h, &ctx, "call_one", search("vermilion")).await;
    assert_eq!(page1["found"], false);
    let c1 = page1["before"].as_str().unwrap().to_owned();
    assert_eq!(bodies(&reads) - before, 2048);

    let page2 = direct(&h, &ctx, "call_two", search_before("vermilion", &c1)).await;
    assert_eq!(page2["found"], false);
    let c2 = page2["before"].as_str().unwrap().to_owned();
    assert_eq!(bodies(&reads) - before, 4096);

    let forged = direct(
        &h,
        &ctx,
        "call_forged",
        search_before("vermilion", "msg_row_2050"),
    )
    .await;
    budget(&forged);
    assert!(
        forged["reason"]
            .as_str()
            .is_some_and(|reason| !reason.is_empty())
    );
    budget(
        &direct(
            &h,
            &ctx,
            "call_reversed",
            search_before("vermilion", "msg_row_4100"),
        )
        .await,
    );
    budget(&direct(&h, &ctx, "call_changed", search_before("crimson", &c2)).await);
    let repeat_c1 = direct(&h, &ctx, "call_repeat_c1", search_before("vermilion", &c1)).await;
    reused(&page2, &repeat_c1);
    assert_eq!(bodies(&reads) - before, 4096);

    let page3 = direct(&h, &ctx, "call_three", search_before("  VeRmIlIoN\t", &c2)).await;
    assert_eq!(page3["lookup"], "scan");
    assert_eq!(page3["found"], false);
    assert_eq!(page3["continuation"], "exhausted");
    assert!(page3.get("stop").is_none());
    let c3 = page3["before"].as_str().unwrap().to_owned();
    assert_eq!(bodies(&reads) - before, 6144);
    assert_eq!(progress(&h, &ctx).await.unwrap().scans, 3);
    assert_eq!(progress(&h, &ctx).await.unwrap().next, Next::Stop);

    budget(
        &direct(
            &h,
            &ctx,
            "call_second_extra",
            search_before("vermilion", &c3),
        )
        .await,
    );
    assert_eq!(bodies(&reads) - before, 6144);
    assert_eq!(progress(&h, &ctx).await.unwrap().scans, 3);
    end_step_and_close(h, &ctx).await;
}

#[compio::test]
async fn racing_qualifying_continuations_at_final_slot_reserve_only_one_scan() {
    let (h, reads) = measured().await;
    seed(
        &h,
        compaction_rows(
            2049,
            json!({"time":{"created":1},"text":"amber cobalt treasure"}),
        ),
    )
    .await;
    promote(&h, "request", ORDINARY).await;
    let ctx = step(&h, "one").await;
    let before = bodies(&reads);
    let p_amber = direct(&h, &ctx, "call_amber", search("amber")).await;
    let c_amber = p_amber["before"].as_str().unwrap().to_owned();
    let p_cobalt = direct(&h, &ctx, "call_cobalt", search("cobalt")).await;
    let c_cobalt = p_cobalt["before"].as_str().unwrap().to_owned();
    assert_eq!(bodies(&reads) - before, 4096);

    let replies = futures_util::future::join_all([
        direct(
            &h,
            &ctx,
            "call_race_amber",
            search_before("amber", &c_amber),
        ),
        direct(
            &h,
            &ctx,
            "call_race_cobalt",
            search_before("cobalt", &c_cobalt),
        ),
    ])
    .await;
    let (mut hits, mut reasons) = (0, 0);
    for reply in replies {
        if reply["lookup"] == "scan" {
            assert_eq!(reply["messageID"], "msg_row_1");
            hits += 1;
        } else {
            budget(&reply);
            reasons += usize::from(
                reply["reason"]
                    .as_str()
                    .is_some_and(|reason| !reason.is_empty()),
            );
        }
    }
    assert_eq!((hits, reasons), (1, 1));
    assert_eq!(bodies(&reads) - before, 4098);
    let trace = progress(&h, &ctx).await.unwrap();
    assert_eq!((trace.scans, trace.stops), (3, 1));
    end_step_and_close(h, &ctx).await;

    let (h, reads) = measured().await;
    let alpha_text = format!("alpha {}", "row ".repeat(600));
    let beta_text = format!("beta {}", "line ".repeat(600));
    let mut rows = compaction_rows(2049, json!({"time":{"created":1},"text":beta_text}));
    rows[2048] = message(
        2049,
        "user",
        json!({"time":{"created":2049},"text":alpha_text}),
    );
    seed(&h, rows).await;
    promote(&h, "request", ORDINARY).await;
    let ctx = step(&h, "one").await;
    let before = bodies(&reads);

    let alpha_hit = direct(&h, &ctx, "call_alpha", search("alpha")).await;
    assert_eq!(alpha_hit["messageID"], "msg_row_2049");
    let (_, alpha_next) = range(&alpha_hit, &alpha_text);
    let beta_page = direct(&h, &ctx, "call_beta_1", search("beta")).await;
    assert_eq!(beta_page["found"], false);
    let c_beta = beta_page["before"].as_str().unwrap().to_owned();
    let beta_hit = direct(&h, &ctx, "call_beta_2", search_before("beta", &c_beta)).await;
    assert_eq!(beta_hit["messageID"], "msg_row_1");
    let (_, beta_next) = range(&beta_hit, &beta_text);
    assert_eq!(bodies(&reads) - before, 2052);

    let replies = futures_util::future::join_all([
        direct(
            &h,
            &ctx,
            "call_race_alpha",
            detail("msg_row_2049", alpha_next),
        ),
        direct(&h, &ctx, "call_race_beta", detail("msg_row_1", beta_next)),
    ])
    .await;
    let (mut winners, mut reasons) = (0, 0);
    for reply in replies {
        if reply["lookup"] == "scan" {
            match reply["messageID"].as_str().unwrap() {
                "msg_row_2049" => assert_eq!(range(&reply, &alpha_text).0, alpha_next),
                "msg_row_1" => assert_eq!(range(&reply, &beta_text).0, beta_next),
                other => panic!("unexpected winner {other}"),
            }
            winners += 1;
        } else {
            budget(&reply);
            reasons += usize::from(
                reply["reason"]
                    .as_str()
                    .is_some_and(|reason| !reason.is_empty()),
            );
        }
    }
    assert_eq!((winners, reasons), (1, 1));
    assert_eq!(bodies(&reads) - before, 2052);
    let trace = progress(&h, &ctx).await.unwrap();
    assert_eq!((trace.scans, trace.missing_ranges, trace.stops), (4, 1, 1));
    end_step_and_close(h, &ctx).await;
}

#[compio::test]
async fn stale_non_next_and_omitted_nested_continuations_are_denied_while_live_program_continuation_works()
 {
    let (h, reads) = measured().await;
    let source = format!("beryl {}", "chunk ".repeat(700));
    h.prompt(&source, "long").await;
    h.prompt("second-fact", "second").await;
    h.prompt("third-fact", "third").await;
    promote(&h, "request", ORDINARY).await;
    let ctx = step(&h, "one").await;
    let first = direct(&h, &ctx, "call_one", search("beryl")).await;
    let (start1, end1) = range(&first, &source);
    assert_eq!(start1, 0);
    let second = direct(&h, &ctx, "call_two", search("second-fact")).await;
    assert_eq!(second["messageID"], "msg_second");
    let spent = bodies(&reads);

    let covered = direct(&h, &ctx, "call_covered", detail("msg_long", 0)).await;
    assert_eq!(covered["lookup"], "reused");
    assert_eq!(covered["messageID"], "msg_long");
    assert_eq!(covered["offset"], 0);
    assert_eq!(covered["next"], end1);
    assert!(covered.get("text").is_none());

    let skipped = direct(&h, &ctx, "call_non_next", detail("msg_long", end1 + 6)).await;
    budget(&skipped);
    assert!(
        skipped["reason"]
            .as_str()
            .is_some_and(|reason| !reason.is_empty())
    );
    budget(&direct(&h, &ctx, "call_unseen", detail("msg_third", 0)).await);
    assert_eq!(bodies(&reads), spent);

    let continued = direct(&h, &ctx, "call_exact", detail("msg_long", end1)).await;
    assert_eq!(continued["lookup"], "scan");
    let (start2, end2) = range(&continued, &source);
    assert_eq!(start2, end1);
    assert!(end2 > end1);

    let consumed = direct(&h, &ctx, "call_consumed", detail("msg_long", end1)).await;
    reused(&continued, &consumed);
    assert_eq!(bodies(&reads), spent);
    let trace = progress(&h, &ctx).await.unwrap();
    assert_eq!((trace.scans, trace.missing_ranges, trace.reuses), (3, 1, 2));
    end_step_and_close(h, &ctx).await;

    let (h, reads) = measured().await;
    let source = format!("quartz {}", "item ".repeat(700));
    h.prompt(&source, "long").await;
    h.prompt("other-fact", "other").await;
    promote(&h, "request", ORDINARY).await;
    let ctx = step(&h, "one").await;
    let omitted = invoke(
        &h,
        &ctx,
        "call_omit",
        "execute",
        &json!({
            "code":"await tools.session_control({action:'history',search:'quartz'}); return 0"
        }),
    )
    .await;
    let receipt = value(output(&omitted));
    let omitted_next = receipt["toolCalls"][0]["structured"]["next"]
        .as_u64()
        .unwrap() as usize;
    assert_eq!(omitted.result.to_text().as_str(), Some("0"));
    assert_eq!(progress(&h, &ctx).await.unwrap().omitted, 1);
    let other = direct(&h, &ctx, "call_other", search("other-fact")).await;
    assert_eq!(other["messageID"], "msg_other");
    let spent = bodies(&reads);
    let denied = direct(
        &h,
        &ctx,
        "call_after_omit",
        detail("msg_long", omitted_next),
    )
    .await;
    budget(&denied);
    assert!(
        denied["reason"]
            .as_str()
            .is_some_and(|reason| !reason.is_empty())
    );
    assert_eq!(bodies(&reads), spent);
    let trace = progress(&h, &ctx).await.unwrap();
    assert_eq!((trace.scans, trace.omitted, trace.stops), (2, 1, 1));
    end_step_and_close(h, &ctx).await;

    let (h, _) = measured().await;
    let source = format!("topaz {}", "part ".repeat(600));
    h.prompt(&source, "long").await;
    h.prompt("other-fact", "other").await;
    promote(&h, "request", ORDINARY).await;
    let ctx = step(&h, "one").await;
    let program = json!({
        "code": "const a=await tools.session_control({action:'history',search:'topaz'}); const b=await tools.session_control({action:'history',search:'other-fact'}); const c=await tools.session_control({action:'history',messageID:a.messageID,offset:a.next}); return [a,b,c]"
    });
    let nested = invoke(&h, &ctx, "call_live_program", "execute", &program).await;
    let replies: Vec<Value> =
        serde_json::from_str(&nested.result.to_text().to_utf8().unwrap()).unwrap();
    assert_eq!(replies.len(), 3);
    assert_eq!(replies[0]["lookup"], "scan");
    assert_eq!(replies[1]["lookup"], "scan");
    assert_eq!(replies[2]["lookup"], "scan");
    let (start1, end1) = range(&replies[0], &source);
    assert_eq!(start1, 0);
    let (start2, end2) = range(&replies[2], &source);
    assert_eq!(start2, end1);
    assert!(end2 > end1);
    let trace = progress(&h, &ctx).await.unwrap();
    assert_eq!(
        (trace.scans, trace.missing_ranges, trace.omitted),
        (3, 1, 0)
    );
    end_step_and_close(h, &ctx).await;
}

#[compio::test]
async fn returning_only_the_text_does_not_issue_the_audited_continuation() {
    let (h, reads) = measured().await;
    let source = format!("prefix {}", "word ".repeat(650));
    h.prompt(&source, "first").await;
    h.prompt("other detail", "second").await;
    promote(&h, "request", ORDINARY).await;
    let ctx = step(&h, "one").await;
    let result = invoke(&h, &ctx, "call_program", "execute", &json!({
        "code":"const hit = await tools.session_control({action:'history',search:'prefix'}); return hit.text"
    })).await;
    let audit = &value(output(&result))["toolCalls"][0]["structured"];
    let (_, end) = range(audit, &source);
    assert_eq!(audit["next"], end);
    assert_eq!(result.result.to_text().as_str(), audit["text"].as_str());
    assert_eq!(progress(&h, &ctx).await.unwrap().next, Next::UseEvidence);
    let other = direct(&h, &ctx, "call_other", search("other detail")).await;
    assert_eq!(other["text"], "other detail");
    let before = bodies(&reads);
    budget(&direct(&h, &ctx, "call_unseen", detail("msg_first", end)).await);
    assert_eq!(bodies(&reads), before);
    end_step_and_close(h, &ctx).await;
}

#[compio::test]
async fn a_consumed_cursor_cannot_be_reissued_by_omitting_the_result() {
    let (h, reads) = measured().await;
    seed(
        &h,
        compaction_rows(
            2049,
            json!({"time":{"created":1},"text":"prefix before checkpoint"}),
        ),
    )
    .await;
    promote(&h, "request", ORDINARY).await;
    let ctx = step(&h, "one").await;
    let first = direct(&h, &ctx, "call_first", search("prefix")).await;
    assert_eq!(first["found"], false);
    let next = search_before("prefix", first["before"].as_str().unwrap());
    let omitted = invoke(
        &h,
        &ctx,
        "call_program",
        "execute",
        &json!({
            "code":format!("await tools.session_control({next}); return 0")
        }),
    )
    .await;
    assert_eq!(omitted.result.to_text().as_str(), Some("0"));
    assert_eq!(
        value(output(&omitted))["toolCalls"][0]["structured"]["lookup"],
        "scan"
    );
    let before = bodies(&reads);
    budget(&direct(&h, &ctx, "call_again", next).await);
    assert_eq!(bodies(&reads), before);
    let observed = progress(&h, &ctx).await.unwrap();
    assert_eq!(
        (observed.scans, observed.omitted, observed.stops),
        (2, 1, 1)
    );
    end_step_and_close(h, &ctx).await;
}

#[compio::test]
async fn cache_eviction_expires_continuations_without_resetting_spent_budget() {
    use ycoding_core::session::read_pipeline::ReadPipeline;

    let (h, reads) = measured().await;
    h.prompt("jade one", "one").await;
    h.prompt("jade two", "two").await;
    h.prompt("jade three", "three").await;
    promote(&h, "request", ORDINARY).await;
    let ctx = step(&h, "one").await;
    let one = direct(&h, &ctx, "call_one", search("jade one")).await;
    assert_eq!(one["messageID"], "msg_one");
    ReadPipeline::for_client(reads.client()).trim_transcript_cache(0);
    assert_eq!(progress(&h, &ctx).await, None);
    let two = direct(&h, &ctx, "call_two", search("jade two")).await;
    assert_eq!(two["messageID"], "msg_two");
    let spent = bodies(&reads);
    let stop = direct(&h, &ctx, "call_three", search("jade three")).await;
    budget(&stop);
    assert!(
        stop["reason"]
            .as_str()
            .is_some_and(|reason| !reason.is_empty())
    );
    assert_eq!(bodies(&reads), spent);
    end_step_and_close(h, &ctx).await;

    let (h, reads) = measured().await;
    let source = format!("jade {}", "word ".repeat(600));
    let mut rows = compaction_rows(2049, json!({"time":{"created":1},"text":"indigo hidden"}));
    rows[2048] = message(2049, "user", json!({"time":{"created":2049},"text":source}));
    seed(&h, rows).await;
    promote(&h, "request", ORDINARY).await;
    let ctx = step(&h, "one").await;
    let hit = direct(&h, &ctx, "call_hit", search("jade")).await;
    assert_eq!(hit["messageID"], "msg_row_2049");
    let (_, end1) = range(&hit, &source);
    let page = direct(&h, &ctx, "call_page", search("indigo")).await;
    assert_eq!(page["found"], false);
    let cursor = page["before"].as_str().unwrap().to_owned();

    ReadPipeline::for_client(reads.client()).trim_transcript_cache(0);
    assert_eq!(progress(&h, &ctx).await, None);
    let after_evict = bodies(&reads);

    let stop_detail = direct(&h, &ctx, "call_expired_next", detail("msg_row_2049", end1)).await;
    budget(&stop_detail);
    assert!(
        stop_detail["reason"]
            .as_str()
            .is_some_and(|reason| !reason.is_empty())
    );
    budget(
        &direct(
            &h,
            &ctx,
            "call_expired_cursor",
            search_before("indigo", &cursor),
        )
        .await,
    );
    budget(&direct(&h, &ctx, "call_evicted_hit", search("jade")).await);
    assert_eq!(bodies(&reads), after_evict);
    end_step_and_close(h, &ctx).await;
}

#[compio::test]
async fn permission_denial_and_cancellation_preserve_qualifying_third_while_session_policy_change_invalidates_it()
 {
    use ycoding_core::tools::{materialization::Error, registry::Failure};

    let (h, reads) = measured().await;
    let source = format!("garnet {}", "step ".repeat(500));
    h.prompt(&source, "garnet").await;
    h.prompt("other note", "other").await;
    promote(&h, "request", ORDINARY).await;
    let ctx = step(&h, "one").await;
    let first = direct(&h, &ctx, "call_one", search("garnet")).await;
    let (_, end1) = range(&first, &source);
    let second = direct(&h, &ctx, "call_two", search("other note")).await;
    assert_eq!(second["messageID"], "msg_other");
    let spent = bodies(&reads);

    let mut cancelled = ctx.clone();
    cancelled.cancellation = Cancellation::default();
    cancelled.cancellation.cancel();
    let aborted = h
        .registry
        .materialize(&[])
        .invoke(
            "session_control",
            domain(&detail("msg_garnet", end1)),
            cancelled,
        )
        .await;
    assert!(matches!(aborted, Err(Error::Execution(Failure::Cancelled))));

    h.fixture.deny("session_control", "history");
    let denied = invoke(
        &h,
        &ctx,
        "call_denied",
        "session_control",
        &detail("msg_garnet", end1),
    )
    .await;
    assert!(denied.output.is_none());
    assert!(matches!(denied.result, llm::ToolResultValue::Error(_)));
    let nested_program = json!({
        "code": format!("return await tools.session_control({})", detail("msg_garnet", end1))
    });
    let nested = invoke(&h, &ctx, "call_nested_denied", "execute", &nested_program).await;
    let audit = value(output(&nested));
    assert_eq!(audit["error"], true);
    assert_eq!(audit["toolCalls"][0]["status"], "error");
    for refused in [&denied, &nested] {
        assert!(
            !refused
                .result
                .to_text()
                .to_utf8()
                .unwrap()
                .contains("step ")
        );
    }
    assert_eq!(bodies(&reads), spent);

    h.fixture.authority.rules.lock().unwrap().pop();
    let recovered = direct(&h, &ctx, "call_restored", detail("msg_garnet", end1)).await;
    assert_eq!(recovered["lookup"], "scan");
    let (start2, end2) = range(&recovered, &source);
    assert_eq!(start2, end1);
    assert!(end2 > end1);
    let trace = progress(&h, &ctx).await.unwrap();
    assert_eq!((trace.scans, trace.missing_ranges), (3, 1));
    end_step_and_close(h, &ctx).await;

    let (h, reads) = measured().await;
    let source = format!("garnet {}", "step ".repeat(500));
    h.prompt(&source, "garnet").await;
    h.prompt("other note", "other").await;
    promote(&h, "request", ORDINARY).await;
    let ctx = step(&h, "one").await;
    let first = direct(&h, &ctx, "call_one", search("garnet")).await;
    let (_, end1) = range(&first, &source);
    let second = direct(&h, &ctx, "call_two", search("other note")).await;
    assert_eq!(second["messageID"], "msg_other");
    h.fixture
        .authority
        .store
        .submit(|tx| {
            let key = tuple_key(&[KeyPart::String(&"ses_tool".into())]);
            let mut row = tx.get::<SessionTable>(&key)?.unwrap();
            row.autonomy_revision += 1;
            let rules: ycoding_schema::permission::Ruleset =
                vec![ycoding_schema::permission::Rule {
                    action: "websearch".into(),
                    resource: "*".into(),
                    effect: ycoding_schema::permission::Effect("deny".into()),
                }];
            row.permission = Some(ycoding_store::session::Document::from_domain(&rules)?);
            SessionTable::put(tx, &row)
        })
        .unwrap()
        .await
        .unwrap();
    assert_eq!(progress(&h, &ctx).await, None);
    let spent = bodies(&reads);
    let stop = direct(&h, &ctx, "call_after_policy", detail("msg_garnet", end1)).await;
    budget(&stop);
    assert!(
        stop["reason"]
            .as_str()
            .is_some_and(|reason| !reason.is_empty())
    );
    budget(&direct(&h, &ctx, "call_repeat_after_policy", search("garnet")).await);
    assert_eq!(bodies(&reads), spent);
    end_step_and_close(h, &ctx).await;
}

#[compio::test]
async fn continuation_carries_across_steps_and_duplicate_admission_and_resets_on_new_request() {
    let (h, reads) = measured().await;
    let tail = "final-command: deploy-from-tag-99";
    let source = format!(
        "before checkpoint: marigold {}{tail}",
        "filler ".repeat(160)
    );
    seed(
        &h,
        compaction_rows(2049, json!({"time":{"created":1},"text":source})),
    )
    .await;
    let req = promote(&h, "request", ORDINARY).await;
    let before = bodies(&reads);

    let ctx = step(&h, "one").await;
    let page = direct(&h, &ctx, "call_one", search("marigold")).await;
    assert_eq!(page["found"], false);
    let cursor = page["before"].as_str().unwrap().to_owned();
    assert_eq!(bodies(&reads) - before, 2048);
    end(&h, &ctx).await;

    assert!(!h.store.admit_input(req).await.unwrap().fresh);

    let ctx = step(&h, "two").await;
    let hit = direct(&h, &ctx, "call_two", search_before("marigold", &cursor)).await;
    assert_eq!(hit["lookup"], "scan");
    assert_eq!(hit["messageID"], "msg_row_1");
    let (_, end1) = range(&hit, &source);
    assert!(end1 < source.len());
    assert!(!hit["text"].as_str().unwrap().contains(tail));
    assert_eq!(bodies(&reads) - before, 2050);
    end(&h, &ctx).await;

    let ctx = step(&h, "three").await;
    let more = direct(&h, &ctx, "call_three", detail("msg_row_1", end1)).await;
    assert_eq!(more["lookup"], "scan");
    assert_eq!(range(&more, &source), (end1, source.len()));
    assert!(more["text"].as_str().unwrap().contains(tail));
    let spent = bodies(&reads);
    let stop = direct(&h, &ctx, "call_stop", search("absent")).await;
    budget(&stop);
    assert!(
        stop["reason"]
            .as_str()
            .is_some_and(|reason| !reason.is_empty())
    );
    assert_eq!(bodies(&reads), spent);
    end(&h, &ctx).await;

    promote(&h, "fresh", ORDINARY).await;
    let ctx = step(&h, "four").await;
    let reset_page = direct(&h, &ctx, "call_fresh_1", search("marigold")).await;
    assert_eq!(reset_page["lookup"], "scan");
    assert_eq!(reset_page["found"], false);
    let fresh_cursor = reset_page["before"].as_str().unwrap().to_owned();
    assert!(bodies(&reads) > spent);
    let recovered = direct(
        &h,
        &ctx,
        "call_fresh_2",
        search_before("marigold", &fresh_cursor),
    )
    .await;
    assert_eq!(recovered["lookup"], "scan");
    assert_eq!(recovered["messageID"], "msg_row_1");
    end_step_and_close(h, &ctx).await;
}

#[compio::test]
async fn edit_deletion_and_staged_revert_invalidate_pending_continuations_without_refund() {
    #[derive(Clone, Copy)]
    enum Mutation {
        Edit,
        Delete,
        Revert,
    }

    for mutation in [Mutation::Edit, Mutation::Delete, Mutation::Revert] {
        let (h, reads) = measured().await;
        h.prompt("opal earlier", "old").await;
        let target_text = format!("opal {}", "detail ".repeat(400));
        let target = promote(&h, "target", &target_text).await;
        h.prompt("companion marker", "other").await;
        promote(&h, "request", ORDINARY).await;
        let ctx = step(&h, "one").await;

        let first = direct(&h, &ctx, "call_one", search("opal")).await;
        assert_eq!(first["messageID"], "msg_target");
        let (_, end1) = range(&first, &target_text);
        let second = direct(&h, &ctx, "call_two", search("companion marker")).await;
        assert_eq!(second["messageID"], "msg_other");

        match mutation {
            Mutation::Edit => {
                h.fixture
                    .authority
                    .store
                    .submit(|tx| {
                        let key = tuple_key(&[KeyPart::String(&"msg_target".into())]);
                        let mut row = tx.get::<MessageTable>(&key)?.unwrap();
                        let JsonValue::Object(fields) = &mut row.data else {
                            panic!("expected a user message");
                        };
                        fields.insert(
                            "text".into(),
                            JsonValue::String("opal edited replacement".into()),
                        );
                        MessageTable::put(tx, &row)
                    })
                    .unwrap()
                    .await
                    .unwrap();
            }
            Mutation::Delete => {
                h.store
                    .delete_message(&ctx.session_id, &target.id, h.clock.now())
                    .await
                    .unwrap();
            }
            Mutation::Revert => {
                let data = json!({"sessionID":"ses_tool", "revert":{"messageID":"msg_target"}});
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
        }

        assert_eq!(progress(&h, &ctx).await, None);
        let before = bodies(&reads);
        let stop = direct(&h, &ctx, "call_stale_next", detail("msg_target", end1)).await;
        budget(&stop);
        assert!(
            stop["reason"]
                .as_str()
                .is_some_and(|reason| !reason.is_empty())
        );
        budget(&direct(&h, &ctx, "call_stale_search", search("opal")).await);
        assert_eq!(bodies(&reads), before);
        end_step_and_close(h, &ctx).await;
    }
}

async fn open_disk_harness(
    path: &std::path::Path,
    root: &std::path::Path,
    create_session: bool,
) -> (Harness, ReadStatement) {
    let store = if create_session {
        ycoding_store::Store::initialize(
            path,
            ycoding_store::Options::core(),
            ycoding_store::native::catalog(ycoding_store::native::DatabaseKind::Core),
            ycoding_store::Metadata::new([11; 16], 1),
        )
    } else {
        ycoding_store::Store::open(
            path,
            ycoding_store::Options::core(),
            ycoding_store::native::catalog(ycoding_store::native::DatabaseKind::Core),
        )
    }
    .unwrap();
    let authority = Fixture::with_store(store);
    if create_session {
        authority.session("ses_tool", None, 2, false, None);
    }
    authority
        .rules
        .lock()
        .unwrap()
        .push(ycoding_schema::permission::Rule {
            action: "*".into(),
            resource: "*".into(),
            effect: ycoding_schema::permission::Effect("allow".into()),
        });
    let policy = policy(&authority, root, Arc::new(Vec::new), Default::default());
    let fixture = ToolFixture {
        authority,
        root: root.to_path_buf(),
        policy,
    };
    let reads = fixture.authority.store.read_statement(usize::MAX);
    let store = store::Service::new(reads.client().clone());
    let h = Harness::with_store(fixture, store, TitleMode::Local, "{}", None).await;
    (h, reads)
}

async fn shutdown_disk_harness(h: Harness, reads: ReadStatement) {
    h.jobs.close();
    let _ = h.execution.coordinator.shutdown().await;
    drop(h.registration);
    drop(h.store);
    drop(h.tools);
    drop(h.execution);
    drop(reads);
    let ToolFixture { authority, .. } = h.fixture;
    let Fixture { store, .. } = authority;
    store.shutdown().unwrap();
}

#[compio::test]
async fn cold_restart_preserves_spend_expires_continuations_and_handles_legacy_record() {
    let dir = std::env::temp_dir().join(format!(
        "history_cold_restart_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let root = std::fs::canonicalize(&dir).unwrap();
    let db = root.join("core.redb");

    // Subcase A: reads = 2 with pending next & before continuations across genuine cold restart.
    let (h, reads) = open_disk_harness(&db, &root, true).await;
    let source = format!("cobalt {} tail-command", "word ".repeat(600));
    let mut rows = compaction_rows(2049, json!({"time":{"created":1},"text":"indigo deep"}));
    rows[2048] = message(2049, "user", json!({"time":{"created":2049},"text":source}));
    seed(&h, rows).await;
    promote(&h, "request", ORDINARY).await;
    let ctx = step(&h, "one").await;
    let hit = direct(&h, &ctx, "call_hit", search("cobalt")).await;
    assert_eq!(hit["messageID"], "msg_row_2049");
    let (_, end1) = range(&hit, &source);
    let page = direct(&h, &ctx, "call_page", search("indigo")).await;
    assert_eq!(page["found"], false);
    let cursor = page["before"].as_str().unwrap().to_owned();
    end(&h, &ctx).await;
    shutdown_disk_harness(h, reads).await;

    let (h, reads) = open_disk_harness(&db, &root, false).await;
    let ctx = step(&h, "two").await;
    let spent = bodies(&reads);
    let stop_next = direct(
        &h,
        &ctx,
        "call_after_restart_next",
        detail("msg_row_2049", end1),
    )
    .await;
    budget(&stop_next);
    assert!(
        stop_next["reason"]
            .as_str()
            .is_some_and(|reason| !reason.is_empty())
    );
    budget(
        &direct(
            &h,
            &ctx,
            "call_after_restart_cursor",
            search_before("indigo", &cursor),
        )
        .await,
    );
    budget(&direct(&h, &ctx, "call_after_restart_hit", search("cobalt")).await);
    assert_eq!(bodies(&reads), spent);
    end(&h, &ctx).await;

    // A genuine new promoted request after cold restart resets spend.
    promote(&h, "fresh", ORDINARY).await;
    let ctx = step(&h, "three").await;
    let fresh_hit = direct(&h, &ctx, "call_fresh_1", search("cobalt")).await;
    assert_eq!(fresh_hit["lookup"], "scan");
    assert_eq!(fresh_hit["messageID"], "msg_row_2049");
    assert!(bodies(&reads) > spent);
    end(&h, &ctx).await;
    shutdown_disk_harness(h, reads).await;

    // Subcase B: reads = 1 survives cold restart (2nd lookup allowed, 3rd stops).
    let (h, reads) = open_disk_harness(&db, &root, false).await;
    let ctx = step(&h, "four").await;
    let second = direct(&h, &ctx, "call_fresh_2", search("unrelated-miss")).await;
    assert_eq!(second["lookup"], "scan");
    assert_eq!(second["found"], false);
    let after_two = bodies(&reads);
    let stop_third = direct(&h, &ctx, "call_fresh_3", search("cobalt")).await;
    budget(&stop_third);
    assert_eq!(bodies(&reads), after_two);

    // Subcase C: legacy persisted Spend JSON (missing extra_search field) decodes conservatively.
    let snapshot = h.fixture.authority.store.snapshot().unwrap();
    let req_seq = snapshot
        .get::<ycoding_store::session::MessageTable>(&tuple_key(&[KeyPart::String(
            &"msg_fresh".into(),
        )]))
        .unwrap()
        .unwrap()
        .seq;
    let step_seq = snapshot
        .get::<ycoding_store::session::MessageTable>(&tuple_key(&[KeyPart::String(
            &"msg_step_four".into(),
        )]))
        .unwrap()
        .unwrap()
        .seq;
    drop(snapshot);
    let kv_key = format!(
        "history-spend:{}",
        stringify_json(&JsonValue::String("ses_tool".into()))
    );
    let legacy = domain(&json!({
        "request": req_seq,
        "reads": 3,
        "bytes": 4096,
        "step": step_seq,
        "step_bytes": 0,
        "explained": false
    }));
    let kv_name: ycoding_schema::LosslessString = kv_key.into();
    h.fixture
        .authority
        .store
        .submit(move |tx| {
            ycoding_store::resources::set_kv(
                tx,
                &kv_name,
                &ycoding_store::session::Document::new(legacy)?,
                1,
            )
        })
        .unwrap()
        .await
        .unwrap();
    end(&h, &ctx).await;
    shutdown_disk_harness(h, reads).await;

    let (h, reads) = open_disk_harness(&db, &root, false).await;
    let ctx = step(&h, "five").await;
    let before_legacy = bodies(&reads);
    let legacy_stop = direct(&h, &ctx, "call_legacy", search("cobalt")).await;
    budget(&legacy_stop);
    assert!(
        legacy_stop["reason"]
            .as_str()
            .is_some_and(|reason| !reason.is_empty())
    );
    assert_eq!(bodies(&reads), before_legacy);
    end(&h, &ctx).await;
    shutdown_disk_harness(h, reads).await;
    let _ = std::fs::remove_dir_all(&root);
}

#[compio::test]
async fn racing_identical_missing_range_and_mid_scan_edit_on_third_read_stay_bounded_and_fenced() {
    let (h, reads) = measured().await;
    let source = format!("peridot {}", "chunk ".repeat(700));
    h.prompt(&source, "long").await;
    h.prompt("companion", "other").await;
    promote(&h, "request", ORDINARY).await;
    let ctx = step(&h, "one").await;
    let first = direct(&h, &ctx, "call_one", search("peridot")).await;
    let (_, end1) = range(&first, &source);
    let second = direct(&h, &ctx, "call_two", search("companion")).await;
    assert_eq!(second["messageID"], "msg_other");
    let before = messages(&reads);

    let replies = futures_util::future::join_all([
        direct(&h, &ctx, "call_race_a", detail("msg_long", end1)),
        direct(&h, &ctx, "call_race_b", detail("msg_long", end1)),
    ])
    .await;
    let mut scans = 0;
    let mut reuses = 0;
    let mut stops = 0;
    let mut scanned = None;
    for reply in &replies {
        match reply.get("lookup").and_then(Value::as_str) {
            Some("scan") => {
                scans += 1;
                assert_eq!(range(reply, &source).0, end1);
                scanned = Some(reply.clone());
            }
            Some("reused") => {
                reuses += 1;
            }
            None => {
                budget(reply);
                stops += 1;
            }
            other => panic!("unexpected lookup {other:?}"),
        }
    }
    assert_eq!(scans, 1);
    assert_eq!(reuses + stops, 1);
    if reuses == 1 {
        let winner = scanned.unwrap();
        let loser = replies.iter().find(|r| r["lookup"] == "reused").unwrap();
        reused(&winner, loser);
    }
    let trace = progress(&h, &ctx).await.unwrap();
    assert_eq!(trace.scans, 3);
    assert!(messages(&reads) > before);
    end_step_and_close(h, &ctx).await;

    // Mid-scan committed edit fences delivery on a 3rd adaptive MissingRange read.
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
    let source = format!("citrine {} obsolete-tail", "word ".repeat(650));
    h.prompt(&source, "source").await;
    h.prompt("marker", "other").await;
    promote(&h, "request", ORDINARY).await;
    let mut ctx = step(&h, "during").await;
    let first = direct(&h, &ctx, "call_one", search("citrine")).await;
    let (_, end1) = range(&first, &source);
    let second = direct(&h, &ctx, "call_two", search("marker")).await;
    assert_eq!(second["messageID"], "msg_other");
    let before = messages(&reads);
    let (sent, receipt) = async_channel::bounded(1);
    let started = AtomicBool::new(false);
    ctx.current = Some(Arc::new(move || {
        let edit = messages(&reads) > before && !started.swap(true, Ordering::AcqRel);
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
                        fields.insert("text".into(), JsonValue::String("citrine current".into()));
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
        "call_third_edited",
        "session_control",
        &detail("msg_source", end1),
    )
    .await;
    release.send(()).unwrap();
    receipt.try_recv().unwrap().await.unwrap();
    drop(gate);
    ctx.current = None;
    assert!(
        result.output.is_none() && result.error.is_some(),
        "a stale 3rd adaptive read must fail before delivery"
    );
    assert!(
        !result
            .result
            .to_text()
            .to_utf8()
            .unwrap()
            .contains("obsolete-tail")
    );
    let stop = direct(&h, &ctx, "call_after_fence", detail("msg_source", end1)).await;
    budget(&stop);
    end_step_and_close(h, &ctx).await;
}

#[compio::test]
async fn tight_program_output_and_omitted_third_continuation_never_issue_unseen_offsets() {
    let (h, reads) = measured().await;
    let source = format!("malachite {}", "item ".repeat(1400));
    h.prompt(&source, "long").await;
    h.prompt("anchor-two", "other").await;
    promote(&h, "request", ORDINARY).await;
    let ctx = step(&h, "one").await;

    let first = direct(&h, &ctx, "call_one", search("malachite")).await;
    let (_, end1) = range(&first, &source);
    let second = direct(&h, &ctx, "call_two", search("anchor-two")).await;
    assert_eq!(second["messageID"], "msg_other");

    // 3rd adaptive MissingRange runs inside execute, produces next: end2, but program returns 0.
    let omitted = invoke(
        &h,
        &ctx,
        "call_omit_third",
        "execute",
        &json!({
            "code": format!("await tools.session_control({}); return 0", detail("msg_long", end1))
        }),
    )
    .await;
    assert_eq!(omitted.result.to_text().as_str(), Some("0"));
    let audit = &value(output(&omitted))["toolCalls"][0]["structured"];
    let (_, end2) = range(audit, &source);
    assert!(end2 > end1 && end2 < source.len());
    assert_eq!(audit["next"], end2);
    assert_eq!(progress(&h, &ctx).await.unwrap().omitted, 1);

    let spent = bodies(&reads);
    let denied = direct(&h, &ctx, "call_fourth_unseen", detail("msg_long", end2)).await;
    budget(&denied);
    assert!(
        denied["reason"]
            .as_str()
            .is_some_and(|reason| !reason.is_empty())
    );
    assert_eq!(bodies(&reads), spent);
    end_step_and_close(h, &ctx).await;

    // Combined array exceeding PAGE_BYTES is not parsed as structured continuations.
    let (h, reads) = measured().await;
    let source = format!("obsidian {}", "data ".repeat(1800));
    h.prompt(&source, "long").await;
    promote(&h, "request", ORDINARY).await;
    let ctx = step(&h, "oversized").await;
    let oversized = invoke(
        &h,
        &ctx,
        "call_over",
        "execute",
        &json!({
            "code": "const a = await tools.session_control({action:'history',search:'obsidian'}); const b = await tools.session_control({action:'history',messageID:a.messageID,offset:a.next}); return [a, b, 'z'.repeat(6000)]"
        }),
    )
    .await;
    let calls = &value(output(&oversized))["toolCalls"];
    let end_b = calls[1]["structured"]["next"].as_u64().unwrap() as usize;
    let trace = progress(&h, &ctx).await.unwrap();
    assert!(
        trace.omitted >= 1,
        "truncated or oversized combined output must not issue continuations"
    );
    let spent = bodies(&reads);
    let denied = direct(&h, &ctx, "call_after_over", detail("msg_long", end_b)).await;
    budget(&denied);
    assert_eq!(bodies(&reads), spent);
    end_step_and_close(h, &ctx).await;
}

#[compio::test]
async fn edit_delete_unstaged_revert_and_agent_change_invalidate_pending_broad_and_detail_continuations()
 {
    #[derive(Clone, Copy)]
    enum Mutation {
        Edit,
        Delete,
        RevertAndUnstage,
    }

    for mutation in [Mutation::Edit, Mutation::Delete, Mutation::RevertAndUnstage] {
        let (h, reads) = measured().await;
        let mut rows = compaction_rows(2049, json!({"time":{"created":1},"text":"zircon deep"}));
        rows[2048] = message(
            2049,
            "user",
            json!({"time":{"created":2049},"text":"zircon recent"}),
        );
        seed(&h, rows).await;
        let target = promote(&h, "target", "zircon marker").await;
        promote(&h, "request", ORDINARY).await;
        let ctx = step(&h, "one").await;

        let p1 = direct(&h, &ctx, "call_one", search("zircon")).await;
        assert_eq!(p1["messageID"], "msg_target");
        let p2 = direct(&h, &ctx, "call_two", search("deep-absent")).await;
        assert_eq!(p2["found"], false);
        let cursor = p2["before"].as_str().unwrap().to_owned();

        match mutation {
            Mutation::Edit => {
                h.fixture
                    .authority
                    .store
                    .submit(|tx| {
                        let key = tuple_key(&[KeyPart::String(&"msg_target".into())]);
                        let mut row = tx.get::<MessageTable>(&key)?.unwrap();
                        let JsonValue::Object(fields) = &mut row.data else {
                            panic!("expected a user message");
                        };
                        fields.insert("text".into(), JsonValue::String("zircon edited".into()));
                        MessageTable::put(tx, &row)
                    })
                    .unwrap()
                    .await
                    .unwrap();
            }
            Mutation::Delete => {
                h.store
                    .delete_message(&ctx.session_id, &target.id, h.clock.now())
                    .await
                    .unwrap();
            }
            Mutation::RevertAndUnstage => {
                let staged = json!({"sessionID":"ses_tool", "revert":{"messageID":"msg_target"}});
                helper::publish(
                    &h.store,
                    &ctx.session_id,
                    "session.revert.staged.1",
                    domain(&staged),
                    h.clock.now(),
                )
                .await
                .unwrap();
                assert_eq!(progress(&h, &ctx).await, None);
                let cleared = json!({"sessionID":"ses_tool"});
                helper::publish(
                    &h.store,
                    &ctx.session_id,
                    "session.revert.cleared.1",
                    domain(&cleared),
                    h.clock.now(),
                )
                .await
                .unwrap();
            }
        }

        assert_eq!(progress(&h, &ctx).await, None);
        let spent = bodies(&reads);
        let stop = direct(
            &h,
            &ctx,
            "call_stale_cursor",
            search_before("deep-absent", &cursor),
        )
        .await;
        budget(&stop);
        assert!(
            stop["reason"]
                .as_str()
                .is_some_and(|reason| !reason.is_empty())
        );
        assert_eq!(bodies(&reads), spent);
        end_step_and_close(h, &ctx).await;
    }

    // Agent change between Step 1 and Step 2 invalidates pending continuation without refund.
    let mut fixture = ToolFixture::new();
    let rules = fixture.authority.rules.clone();
    let authority = ycoding_core::tools::policy::Authority {
        store: fixture.authority.store.client(),
        agents: Arc::new(move |agent| {
            let name = agent.and_then(|id| id.as_str()).unwrap_or("test");
            matches!(name, "test" | "other-agent")
                .then(|| (name.into(), rules.lock().unwrap().clone()))
        }),
    };
    fixture.policy = Arc::new(ycoding_core::tools::context::policy::LeafPolicy {
        permissions: ycoding_core::tools::policy::permissions::Permissions::new(
            authority.clone(),
            ycoding_schema::project_id::ProjectId::new("project").unwrap(),
            fixture.authority.publisher(),
        ),
        guardrails: ycoding_core::process::guardrails::Guardrails::new(
            authority,
            ycoding_core::process::guardrails::Settings {
                workdir: fixture.root.to_string_lossy().as_ref().into(),
                custom: Arc::new(Vec::new),
                enabled: true,
                limits: Default::default(),
            },
            fixture.authority.publisher(),
        ),
    });
    let reads = fixture.authority.store.read_statement(usize::MAX);
    let store = store::Service::new(reads.client().clone());
    let h = Harness::with_store(fixture, store, TitleMode::Local, "{}", None).await;
    let source = format!("topaz {} end-fact", "word ".repeat(600));
    h.prompt(&source, "long").await;
    h.prompt("other-fact", "other").await;
    promote(&h, "request", ORDINARY).await;
    let ctx1 = step(&h, "one").await;
    let first = direct(&h, &ctx1, "call_one", search("topaz")).await;
    let (_, end1) = range(&first, &source);
    let second = direct(&h, &ctx1, "call_two", search("other-fact")).await;
    assert_eq!(second["messageID"], "msg_other");
    end(&h, &ctx1).await;

    h.fixture
        .authority
        .store
        .submit(|tx| {
            let key = tuple_key(&[KeyPart::String(&"ses_tool".into())]);
            let mut row = tx.get::<SessionTable>(&key)?.unwrap();
            row.agent = Some("other-agent".into());
            SessionTable::put(tx, &row)
        })
        .unwrap()
        .await
        .unwrap();
    let mut ctx2 = Context::new("ses_tool", "other-agent", "msg_step_two", "call_two").unwrap();
    helper::publish(
        &h.store,
        &ctx2.session_id,
        "session.step.started.1",
        domain(&json!({
            "sessionID":"ses_tool", "assistantMessageID":"msg_step_two", "agent":"other-agent",
            "model":{"providerID":"openai","id":"gpt-reasoning"}
        })),
        h.clock.now(),
    )
    .await
    .unwrap();
    ctx2.attribution = usage_attribution::entry(
        &h.fixture.authority.store.client(),
        ctx2.session_id.as_lossless(),
    )
    .await
    .unwrap();
    assert!(ctx2.attribution.anchor().is_some());
    assert_eq!(progress(&h, &ctx2).await, None);
    let spent = bodies(&reads);
    let stop = direct(&h, &ctx2, "call_other_agent", detail("msg_long", end1)).await;
    budget(&stop);
    assert!(
        stop["reason"]
            .as_str()
            .is_some_and(|reason| !reason.is_empty())
    );
    assert_eq!(bodies(&reads), spent);
    end_step_and_close(h, &ctx2).await;
}

#[compio::test]
async fn successful_final_fourth_page_omits_continuation() {
    // A successful final 4th page reaching source.len() omits continuation.
    let (h, reads) = measured().await;
    let source = format!("anchor: ivory {}", "x".repeat(2100));
    seed(
        &h,
        compaction_rows(4097, json!({"time":{"created":1},"text":source})),
    )
    .await;
    promote(&h, "request", ORDINARY).await;
    let ctx = step(&h, "one").await;
    let before = bodies(&reads);

    let p1 = direct(&h, &ctx, "call_one", search("ivory")).await;
    let c1 = p1["before"].as_str().unwrap().to_owned();
    let p2 = direct(&h, &ctx, "call_two", search_before("ivory", &c1)).await;
    let c2 = p2["before"].as_str().unwrap().to_owned();
    let hit = direct(&h, &ctx, "call_three", search_before("ivory", &c2)).await;
    let (start1, end1) = range(&hit, &source);
    assert_eq!(start1, 0);
    assert!(end1 < source.len());
    assert!(hit.get("continuation").is_none());

    let fourth = direct(&h, &ctx, "call_four", detail("msg_row_1", end1)).await;
    let (start2, end2) = range(&fourth, &source);
    assert_eq!(start2, end1);
    assert_eq!(end2, source.len());
    assert!(fourth.get("next").is_none());
    assert!(fourth.get("stop").is_none());
    assert!(fourth.get("continuation").is_none());
    assert_eq!(bodies(&reads) - before, 4098);
    end_step_and_close(h, &ctx).await;
}
