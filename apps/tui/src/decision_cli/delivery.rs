use super::{
    Result, error,
    follow_state::{self as state, LEDGER},
    native, shell_command, text,
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    time::Duration,
};
use ycoding_client::{Client, Error, Location, Scope};

pub(super) fn configure(saved: &mut Option<Value>, requested: &[String]) -> Result<()> {
    if saved.is_none() && requested.is_empty() {
        return Ok(());
    }
    if requested.is_empty()
        || saved.as_ref().is_some_and(|saved| {
            targets(saved).iter().any(|target| {
                !requested.iter().any(|id| target["target"] == *id)
                    && (target.get("inflight").is_some() || !events(target, "outbox").is_empty())
            })
        })
    {
        return Err(state::failure("delivery-targets-changed"));
    }
    let previous = saved
        .take()
        .unwrap_or_else(|| json!({"announced":[],"targets":[]}));
    let mut existing: Vec<_> = targets(&previous)
        .iter()
        .filter(|target| requested.iter().any(|id| target["target"] == *id))
        .cloned()
        .collect();
    for target in requested {
        if !existing.iter().any(|value| value["target"] == *target) {
            existing.push(json!({"target":target,"outbox":[]}));
        }
    }
    *saved = Some(json!({"announced":previous["announced"],"targets":existing}));
    Ok(())
}

fn events<'a>(value: &'a Value, field: &str) -> &'a [Value] {
    value[field]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
}
fn targets(value: &Value) -> &[Value] {
    events(value, "targets")
}
fn field<'a>(value: &'a Value, field: &str) -> &'a str {
    value[field].as_str().unwrap_or_default()
}
fn object(value: &mut Value) -> Result<&mut serde_json::Map<String, Value>> {
    value
        .as_object_mut()
        .ok_or_else(|| state::failure("state-invalid"))
}
fn list<'a>(value: &'a mut Value, field: &str) -> Result<&'a mut Vec<Value>> {
    value[field]
        .as_array_mut()
        .ok_or_else(|| state::failure("state-invalid"))
}

pub(super) fn enqueue(delivery: &mut Value, root: &str, receipt: &Value) -> Result<()> {
    let kind = field(receipt, "kind");
    let id = field(receipt, "id");
    let session = field(receipt, "sessionID");
    if id.is_empty() {
        return Ok(());
    }
    let mut event = json!({"id":id,"sessionID":session});
    let ty = field(receipt, "type");
    let request = field(receipt, "requestKind");
    if kind == "reconciliation" {
        event["type"] = json!("watch.reconciliation");
        event["reason"] = receipt["reason"].clone();
        event["evidence"] = receipt["evidence"].clone();
    } else if matches!(kind, "durable" | "interruption")
        && receipt["compaction"] != true
        && (ty == "session.execution.failed"
            || ty == "session.execution.interrupted"
                && session == root
                && receipt["unrecovered"] == true
                && receipt["rootActive"] == false)
    {
        event["type"] = json!(ty);
        event["seq"] = receipt["seq"].clone();
    } else if matches!(kind, "pending" | "request-observed" | "project-escalation")
        && state::REQUESTS.contains(&request)
    {
        event["requestKind"] = json!(request);
        for field in ["parentID", "fingerprint", "revision"] {
            if let Some(value) = receipt.get(field) {
                event[field] = value.clone();
            }
        }
        if kind == "project-escalation" {
            event["escalated"] = json!(true);
        }
        let key = json!(format!(
            "{}{}",
            if kind == "project-escalation" {
                "project-escalation:"
            } else {
                ""
            },
            state::base_key(&event)
        ));
        let announced = list(delivery, "announced")?;
        if announced.contains(&key) {
            return Ok(());
        }
        if announced.len() >= LEDGER {
            return Err(state::failure("budget-exhausted"));
        }
        announced.push(key);
    } else if matches!(kind, "reply-observed" | "request-ended-observed")
        && state::REQUESTS.contains(&request)
    {
        let key = state::base_key(receipt);
        let escalation = format!("project-escalation:{key}");
        list(delivery, "announced")?.retain(|value| value != &key && value != &escalation);
        for target in list(delivery, "targets")? {
            list(target, "outbox")?.retain(|item| state::base_key(item) != key);
        }
        return Ok(());
    } else {
        return Ok(());
    }
    for target in list(delivery, "targets")? {
        let outbox = list(target, "outbox")?;
        if outbox.len() >= LEDGER {
            return Err(state::failure("budget-exhausted"));
        }
        outbox.push(event.clone());
    }
    Ok(())
}

async fn dots(
    client: &Client,
    location: &Location,
    operation: &str,
    request: Value,
) -> Result<Value> {
    native::call(
        client,
        operation,
        Scope::Location(location.clone()),
        request,
    )
    .await
}

async fn listing(client: &Client, location: &Location) -> Result<Value> {
    Ok(dots(client, location, "dots.threads", json!({})).await?["data"].take())
}
fn resolve(delivery: &Value, listing: &Value) -> Result<BTreeMap<String, String>> {
    targets(delivery)
        .iter()
        .map(|target| {
            let target = field(target, "target");
            let thread = if target == "dot" {
                listing["rootThreadID"].as_str()
            } else {
                events(listing, "threads")
                    .iter()
                    .any(|thread| thread["threadID"] == target)
                    .then_some(target)
            };
            Ok((
                target.into(),
                thread
                    .filter(|thread| *thread != "dot" && super::command::thread_id(thread))
                    .ok_or_else(|| state::failure("delivery-target-unavailable"))?
                    .into(),
            ))
        })
        .collect()
}
pub(super) async fn validate(client: &Client, location: &Location, delivery: &Value) -> Result<()> {
    for attempt in 0..10 {
        match listing(client, location).await {
            Ok(listing) => {
                resolve(delivery, &listing)?;
                return Ok(());
            }
            Err(failure) if native::retryable(&failure) && attempt < 9 => {
                compio::time::sleep(backoff(attempt)).await
            }
            Err(_) => break,
        }
    }
    Err(state::failure("delivery-failed"))
}
pub(super) fn backoff(attempt: usize) -> Duration {
    Duration::from_millis(100 * (1 << attempt.min(6)))
}

pub(super) struct Send {
    target: String,
    batch: Value,
}

pub(super) fn has_work(delivery: &Value) -> bool {
    targets(delivery)
        .iter()
        .any(|target| target.get("inflight").is_some() || !events(target, "outbox").is_empty())
}

pub(super) async fn prepare(
    client: &Client,
    location: &Location,
    root: &str,
    delivery: &mut Value,
    pending: &BTreeMap<String, Value>,
) -> Result<VecDeque<Send>> {
    let current = listing(client, location).await?;
    let resolved = resolve(delivery, &current)?;
    let items = native::machine(client, "decision.list", json!({})).await?;
    let live: BTreeSet<_> = pending
        .values()
        .chain(native::array(&items, "data")?)
        .map(state::base_key)
        .collect();
    list(delivery, "announced")?.retain(|item| {
        item.as_str().is_some_and(|key| {
            live.contains(key.strip_prefix("project-escalation:").unwrap_or(key))
        })
    });
    let mut sends = VecDeque::new();
    for target in list(delivery, "targets")? {
        let name = field(target, "target").to_owned();
        let thread = resolved
            .get(&name)
            .ok_or_else(|| state::failure("delivery-target-unavailable"))?;
        let batch = if let Some(batch) = target.get("inflight") {
            if batch["threadID"] == *thread {
                batch.clone()
            } else {
                form(root, thread, events(batch, "events").to_vec())
            }
        } else {
            let outbox = list(target, "outbox")?;
            if outbox.is_empty() {
                continue;
            }
            form(root, thread, outbox.drain(..outbox.len().min(20)).collect())
        };
        target["inflight"] = batch.clone();
        sends.push_back(Send {
            target: name,
            batch,
        });
    }
    Ok(sends)
}

fn form(root: &str, thread: &str, events: Vec<Value>) -> Value {
    let stringify = |event: &Value, key: &str| {
        event
            .get(key)
            .map(|value| {
                value
                    .as_str()
                    .map(str::to_owned)
                    .unwrap_or_else(|| value.to_string())
            })
            .unwrap_or_default()
    };
    let keys = events
        .iter()
        .map(|event| {
            [
                "type",
                "requestKind",
                "sessionID",
                "id",
                "seq",
                "parentID",
                "fingerprint",
                "revision",
                "escalated",
                "ownerSessionID",
                "removed",
                "snapshot",
                "reason",
                "evidence",
            ]
            .map(|field| match field {
                "escalated" | "removed" if event[field] == true => field.into(),
                "snapshot" if event[field] == true => stringify(event, "members"),
                "escalated" | "removed" | "snapshot" => String::new(),
                _ => stringify(event, field),
            })
            .join("\0")
        })
        .collect::<Vec<_>>();
    let hash = state::digest(&json!([root, thread, keys]).to_string());
    let variant = b"89ab"[(hash.as_bytes()[16] as char)
        .to_digit(16)
        .unwrap_or_default() as usize
        & 3] as char;
    let id = format!(
        "{}-{}-8{}-{variant}{}-{}",
        &hash[..8],
        &hash[8..12],
        &hash[13..16],
        &hash[17..20],
        &hash[20..32]
    );
    json!({"threadID":thread,"clientMessageID":id,"events":events})
}

pub(super) struct Sent {
    record: Value,
    reason: Option<String>,
    rotated: bool,
}

pub(super) async fn send(
    client: Client,
    location: Location,
    root: String,
    work: Send,
    allow_resume: bool,
) -> Result<Sent> {
    let thread = field(&work.batch, "threadID");
    let id = field(&work.batch, "clientMessageID");
    let events = events(&work.batch, "events");
    let items = native::machine(&client, "decision.list", json!({})).await?;
    let items = native::array(&items, "data")?;
    let mut lines = vec![format!("YCoding watch ({root}):")];
    for (index, event) in events.iter().enumerate() {
        lines.push(format!("{}. {}", index + 1, event_text(event, items)?));
    }
    let request = json!({"params":{"threadID":thread},"payload":{"text":lines.join("\n"),"clientMessageID":id,"mode":"send"}});
    let mut record = json!({"kind":"delivery","target":work.target,"threadID":thread,"clientMessageID":id,"mode":"send","events":events});
    let mut reason = None;
    let mut rotated = false;
    match dots(&client, &location, "dots.thread.send", request).await {
        Ok(reply) => {
            let admission = native::string(&reply["data"], "admission")?;
            record["outcome"] = json!(
                if matches!(admission, "started" | "steered" | "duplicate") {
                    "delivered"
                } else {
                    "unknown"
                }
            );
            record["admission"] = json!(admission);
        }
        Err(error) if native::retryable(&error) => record["outcome"] = json!("unknown"),
        Err(error) => {
            record["outcome"] = json!("failed");
            if let Some(Error::Server { payload, .. }) = native::source(&error)
                && let Ok(body) = crate::wire::decode(payload.clone())
            {
                let mut rejection = json!({});
                if let Some(code) = body["rejection"]["code"].as_i64() {
                    rejection["code"] = json!(code);
                }
                for (key, limit) in [("errorCode", 128), ("errorType", 128), ("message", 1000)] {
                    if let Some(text) = clean(&body["rejection"][key], limit) {
                        rejection[key] = json!(text);
                    }
                }
                let mut parts = Vec::new();
                if let Some(message) = clean(&body["message"], 1000) {
                    parts.push(message);
                }
                if rejection != json!({}) {
                    let mut labels = Vec::new();
                    for (key, label) in [
                        ("code", "code"),
                        ("errorType", "type"),
                        ("errorCode", "error"),
                    ] {
                        if let Some(value) = rejection.get(key) {
                            labels.push(format!(
                                "{label} {}",
                                value
                                    .as_str()
                                    .map(str::to_owned)
                                    .unwrap_or_else(|| value.to_string())
                            ));
                        }
                    }
                    parts.push(format!(
                        "ChatGPT rejection{}{}",
                        if labels.is_empty() {
                            String::new()
                        } else {
                            format!(" {}", labels.join(", "))
                        },
                        rejection["message"]
                            .as_str()
                            .map(|message| format!(": {message}"))
                            .unwrap_or_default()
                    ));
                    let missing = rejection["message"]
                        .as_str()
                        .is_some_and(|msg| msg.contains("thread not found"));
                    record["rejection"] = rejection;
                    if missing
                        && allow_resume
                        && work.target == "dot"
                        && dots(&client, &location, "dots.resume", json!({}))
                            .await
                            .is_ok()
                    {
                        rotated = listing(&client, &location).await.is_ok_and(|listing| {
                            listing["rootThreadID"]
                                .as_str()
                                .is_some_and(|root| root != thread)
                        });
                    }
                }
                if !parts.is_empty() {
                    reason = Some(format!("{thread}: {}", parts.join(" ")));
                }
            }
        }
    }
    Ok(Sent {
        record,
        reason,
        rotated,
    })
}

pub(super) enum Settlement {
    Delivered,
    Retry { rotated: bool },
}
pub(super) fn settle(delivery: &mut Value, sent: Sent) -> Result<Settlement> {
    super::write_line(&sent.record.to_string()).map_err(|_| state::failure("output-failed"))?;
    match field(&sent.record, "outcome") {
        "delivered" => {
            let target = list(delivery, "targets")?
                .iter_mut()
                .find(|target| target["target"] == sent.record["target"])
                .ok_or_else(|| state::failure("state-invalid"))?;
            object(target)?.remove("inflight");
            Ok(Settlement::Delivered)
        }
        "unknown" => Ok(Settlement::Retry { rotated: false }),
        _ if sent.rotated => Ok(Settlement::Retry { rotated: true }),
        _ => Err(state::detail("delivery-failed", sent.reason.as_deref())),
    }
}
fn clean(value: &Value, limit: usize) -> Option<String> {
    let value: String = value
        .as_str()?
        .chars()
        .map(|c| {
            if matches!(c,'\0'..='\x1f'|'\x7f'..='\u{9f}') {
                ' '
            } else {
                c
            }
        })
        .collect();
    let value = super::bounded(value.trim(), limit);
    (!value.is_empty()).then_some(value)
}

fn event_text(event: &Value, items: &[Value]) -> Result<String> {
    let id = field(event, "id");
    let session = field(event, "sessionID");
    let ty = field(event, "type");
    let request = field(event, "requestKind");
    if ty == "watch.reconciliation" {
        let mut evidence = field(event, "evidence").to_owned();
        for label in [
            "State:",
            "Work:",
            "Counts:",
            "Action:",
            "Read tasks:",
            "Read members:",
        ] {
            evidence = evidence.replace(&format!("; {label}"), &format!("\n   {label}"));
        }
        return Ok(format!(
            "Session {session}: {}\n   {evidence}\n   Inspect/resume: {}",
            field(event, "reason"),
            shell_command(&["ycoding", "decision", "watch", session, "--family"])
        ));
    }
    if event["snapshot"] == true {
        let members = events(event, "members")
            .iter()
            .map(|member| {
                format!(
                    "member {} {}",
                    field(member, "sessionID"),
                    member["ownerSessionID"]
                        .as_str()
                        .map(|owner| format!("is owned by {owner}"))
                        .unwrap_or_else(|| "has no owner".into())
                )
            })
            .collect::<Vec<_>>()
            .join("; ");
        return Ok(format!(
            "Project {id} ownership when this watch started (current state, not a change; revision {}): {members}.\n   Read: ycoding api coordination.get --param groupID={}",
            event["revision"],
            super::shell_arg(id)
        ));
    }
    if matches!(ty, "owner-changed" | "owner-released") {
        let owner = event["ownerSessionID"]
            .as_str()
            .map(|owner| format!("is owned by {owner}"))
            .unwrap_or_else(|| "has no owner".into());
        return Ok(format!(
            "Project {id}: member {session} {owner}{} ({ty}, revision {}).\n   Read: ycoding api coordination.get --param groupID={}",
            if event["removed"] == true {
                "; its ownership record was removed"
            } else {
                ""
            },
            event["revision"],
            super::shell_arg(id)
        ));
    }
    if !ty.is_empty() {
        let phrase = match ty {
            "session.execution.started" => "execution started",
            "session.execution.succeeded" => "execution succeeded",
            "session.execution.failed" => "execution failed",
            "session.execution.interrupted" => "execution interrupted",
            "session.work.completed" => "accepted a work-completion receipt",
            _ => return Err(error("Invalid saved delivery event")),
        };
        return Ok(format!(
            "Session {session} {phrase} (event {id}, seq {}).\n   Read: {}",
            event["seq"],
            shell_command(&[
                "ycoding",
                "api",
                "session.snapshot",
                "--param",
                &format!("sessionID={session}"),
                "--param",
                "limit=50"
            ])
        ));
    }
    let parent = event["parentID"].as_str();
    let mut lines = vec![format!(
        "{request} {id} pending in {session}{}{}.",
        parent
            .map(|parent| format!(" (parent {parent})"))
            .unwrap_or_default(),
        if event["escalated"] == true {
            ", escalated to the user by its Project"
        } else {
            ""
        }
    )];
    if request == "child-question" {
        if let Some(parent) = parent {
            lines.extend([
                format!(
                    "   Answer [template]: {}",
                    shell_command(&[
                        "ycoding",
                        "api",
                        "session.subagent.answer",
                        "--param",
                        &format!("parentID={parent}"),
                        "--param",
                        &format!("childID={session}"),
                        "--param",
                        &format!("questionID={id}"),
                        "--data",
                        r#"{"text":"<answer:text>"}"#
                    ])
                ),
                "      Replace <answer:text> with the answer text.".into(),
                format!("   Read: ycoding api session.subagent.list --param parentID={parent}"),
            ]);
        }
    } else if let Some(item) = items
        .iter()
        .find(|item| item["kind"] == request && item["sessionID"] == session && item["id"] == id)
    {
        let mut detail = vec![format!(
            "   {}",
            text::line(native::string(item, "summary")?)
        )];
        detail.extend(
            super::choices(item, true)?
                .lines()
                .map(|line| format!("   {line}")),
        );
        let detail = detail.join("\n");
        lines.push(if detail.encode_utf16().count()>1500 {"   It is too large to include here; run ycoding decision list --json for its decide commands.".into()} else {detail});
    } else {
        lines.extend([
            "   It is not listed by ycoding decision list now; it may have settled.".into(),
            "   Read: ycoding decision list --json".into(),
        ]);
    }
    Ok(lines.join("\n"))
}
