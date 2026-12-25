use ycoding_core::session::{skill_status, store::Service};
use ycoding_schema::{
    DomainDecode, DomainEncode, JsonValue, LosslessString, instruction, parse_json, session,
    session_message,
    session_skill_status::{Info, State},
};
use ycoding_store::session::{Message, NewEvent};

#[path = "autonomy_support/mod.rs"]
mod support;

fn id() -> session::Id {
    session::Id::new("ses_one").unwrap()
}

async fn publish(service: &Service, kind: &str, event: &str, now: i64, fields: &str) {
    service
        .publish(NewEvent {
            id: event.into(),
            aggregate_id: "ses_one".into(),
            created: now,
            type_: format!("{kind}.1").into(),
            data: parse_json(&format!(r#"{{"sessionID":"ses_one"{fields}}}"#)).unwrap(),
        })
        .await
        .unwrap();
}

async fn activate(service: &Service, event: &str, now: i64, skill: &str, conflicts: &str) {
    publish(
        service,
        "session.skill.activated",
        event,
        now,
        &format!(r#","id":"{skill}","name":"{skill} name","text":"{skill} body"{conflicts}"#),
    )
    .await;
}

async fn skill_tool(service: &Service, assistant: &str, now: i64, skill: &str, output: &str) {
    publish(
        service,
        "session.step.started",
        &format!("evt_{assistant}_step"),
        now,
        &format!(
            r#","assistantMessageID":"msg_{assistant}","agent":"build","model":{{"providerID":"local","id":"test"}}"#
        ),
    )
    .await;
    for (kind, suffix, fields) in [
        (
            "session.tool.input.started",
            "input",
            r#","name":"skill""#.to_string(),
        ),
        (
            "session.tool.input.ended",
            "ended",
            r#","text":"{}""#.to_string(),
        ),
        (
            "session.tool.called",
            "called",
            format!(r#","input":{{"id":"{skill}"}},"executed":false"#),
        ),
        (
            "session.tool.success",
            "success",
            format!(r#","structured":{output},"content":[],"executed":false"#),
        ),
    ] {
        publish(
            service,
            kind,
            &format!("evt_{assistant}_{suffix}"),
            now + 1,
            &format!(
                r#","assistantMessageID":"msg_{assistant}","callID":"call_{assistant}"{fields}"#
            ),
        )
        .await;
    }
}

fn statuses(service: &Service, keys: &[&str]) -> Vec<Info> {
    let keys = keys
        .iter()
        .map(|key| instruction::Key::decode(&JsonValue::String((*key).into())).unwrap())
        .collect::<Vec<_>>();
    skill_status::list(&service.transcript(&id()).unwrap(), &keys)
}

fn find<'a>(statuses: &'a [Info], skill: &str) -> &'a Info {
    statuses
        .iter()
        .find(|status| status.id.as_str() == Some(skill))
        .unwrap()
}

fn reason(status: &Info) -> Option<&str> {
    match &status.state {
        State::Active => None,
        State::Inactive { inactive_reason } => inactive_reason.as_str(),
    }
}

fn names(status: &Info) -> Vec<(String, String)> {
    status
        .conflicts
        .iter()
        .map(|conflict| {
            (
                conflict.r#type.as_str().unwrap().into(),
                conflict.id.as_str().unwrap().into(),
            )
        })
        .collect()
}

#[compio::test]
async fn cold_skills_read_winners_instead_of_reconstructing_holder_history() {
    use ycoding_store::{
        KeyPart, Metadata, Options, Store, native, project,
        session::{MessageTable, SessionTable},
        tuple_key,
    };

    let root = std::env::temp_dir().join(format!("ycoding-cold-skills-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let path = root.join("skills.redb");
    let catalog = native::catalog(native::DatabaseKind::Core);
    let store =
        Store::initialize(&path, Options::core(), catalog, Metadata::new([81; 16], 1)).unwrap();
    store
        .submit(|tx| {
            project::ProjectTable::insert(tx, &project::Project {
                id: "prj_one".into(), worktree: "/project".into(), vcs: None, name: None,
                icon_url: None, icon_url_override: None, icon_color: None,
                time_created: 1, time_updated: 1, time_initialized: None, sandboxes: vec![], commands: None,
            })?;
            SessionTable::insert(tx, &support::record("ses_one"))?;
            for seq in 0..260 {
                let skill = if seq % 2 == 0 { "alpha" } else { "beta" };
                MessageTable::insert(tx, &Message {
                    id: format!("msg_repeat_{seq}").into(),
                    session_id: "ses_one".into(),
                    type_: "skill".into(),
                    seq,
                    time_created: seq,
                    time_updated: seq,
                    data: parse_json(&format!(
                        r#"{{"skill":"{skill}","name":"{skill}","text":"body {seq}","time":{{"created":1}}}}"#
                    )).unwrap(),
                })?;
            }
            Ok(())
        })
        .unwrap()
        .await
        .unwrap();
    store.shutdown().unwrap();
    let store = Store::open(&path, Options::core(), catalog).unwrap();
    let owner = Service::new(store.client());
    let read = store.read_statement(usize::MAX);
    let cold = Service::new(read.client().clone())
        .skills(&id(), &[])
        .unwrap();
    assert_eq!(cold, statuses(&owner, &[]));
    assert_eq!(cold.len(), 2);
    assert_eq!(cold[0].content.as_str(), Some("body 258"));
    assert_eq!(cold[1].content.as_str(), Some("body 259"));
    assert!(
        read.usage().rows <= 2,
        "cold query read {} rows for two winning holders",
        read.usage().rows
    );
    store
        .submit(|tx| {
            let key = tuple_key(&[KeyPart::String(&"msg_repeat_258".into())]);
            let mut row = tx.get::<MessageTable>(&key)?.unwrap();
            row.data = parse_json(
                r#"{"skill":"alpha","name":"alpha","text":"changed","time":{"created":1}}"#,
            )
            .unwrap();
            MessageTable::put(tx, &row)?;
            tx.delete::<MessageTable>(&tuple_key(&[KeyPart::String(&"msg_repeat_259".into())]))
        })
        .unwrap()
        .await
        .unwrap();
    let prior = owner.skills(&id(), &[]).unwrap();
    assert_eq!(prior[0].content.as_str(), Some("changed"));
    assert_eq!(prior[1].content.as_str(), Some("body 257"));
    assert_eq!(prior, statuses(&owner, &[]));
    publish(
        &owner,
        "session.revert.committed",
        "evt_revert_skills",
        300,
        r#","to":"msg_repeat_250""#,
    )
    .await;
    let reverted = owner.skills(&id(), &[]).unwrap();
    assert_eq!(reverted[0].content.as_str(), Some("body 248"));
    assert_eq!(reverted[1].content.as_str(), Some("body 249"));
    assert_eq!(reverted, statuses(&owner, &[]));
    drop(owner);
    drop(read);
    store.shutdown().unwrap();
    std::fs::remove_dir_all(root).unwrap();
}

#[compio::test]
async fn prepared_skills_reuse_the_fold_but_not_the_current_instruction_keys() {
    let store = support::store();
    let service = Service::new(store.client());
    let other = session::Id::new("ses_two").unwrap();
    service
        .publish(NewEvent {
            id: "evt_other".into(),
            aggregate_id: "ses_two".into(),
            created: 1,
            type_: "session.skill.activated.1".into(),
            data: parse_json(
                r#"{"sessionID":"ses_two","id":"other","name":"Other","text":"Other body"}"#,
            )
            .unwrap(),
        })
        .await
        .unwrap();
    assert!(service.skills(&id(), &[]).unwrap().is_empty());
    activate(
        &service,
        "evt_alpha",
        1,
        "alpha",
        r#","conflicts":{"skills":["beta"],"instructions":["core/decision-input"]}"#,
    )
    .await;
    skill_tool(
        &service,
        "beta",
        2,
        "beta",
        r#"{"name":"beta name","directory":"/skills/beta","output":"beta body"}"#,
    )
    .await;
    publish(
        &service,
        "session.step.started",
        "evt_close_skill_holder",
        4,
        r#","assistantMessageID":"msg_regular","agent":"build","model":{"providerID":"local","id":"test"}"#,
    )
    .await;
    let cold = service.skills(&id(), &[]).unwrap();
    assert_eq!(cold, statuses(&service, &[]));
    let other_status = service.skills(&other, &[]).unwrap();
    assert_eq!(other_status.len(), 1);
    let read = store.read_statement(usize::MAX);
    let warm = Service::new(read.client().clone());
    let instruction =
        instruction::Key::decode(&JsonValue::String("core/decision-input".into())).unwrap();
    assert_eq!(
        warm.skills(&id(), &[instruction]).unwrap(),
        statuses(&service, &["core/decision-input"])
    );
    assert_eq!(warm.skills(&id(), &[]).unwrap(), cold);
    assert_eq!(
        read.usage().rows,
        0,
        "warm status refolded durable messages"
    );

    publish(
        &service,
        "session.step.started",
        "evt_unrelated_step",
        8,
        r#","assistantMessageID":"msg_unrelated","agent":"build","model":{"providerID":"local","id":"test"}"#,
    )
    .await;
    assert_eq!(warm.skills(&id(), &[]).unwrap(), cold);
    assert_eq!(read.usage().rows, 0, "ordinary messages discarded status");

    publish(
        &service,
        "session.skill.deactivated",
        "evt_off_beta",
        9,
        r#","id":"beta","activationMessageID":"msg_beta","reason":"conflict_resolved""#,
    )
    .await;
    assert_eq!(warm.skills(&other, &[]).unwrap(), other_status);
    assert_eq!(read.usage().rows, 0, "another Session was invalidated");
    let after = service.skills(&id(), &[]).unwrap();
    assert_eq!(after, statuses(&service, &[]));
    assert_eq!(reason(find(&after, "beta")), Some("conflict_resolved"));
    assert!(find(&after, "alpha").conflicts.is_empty());
    publish(
        &service,
        "session.agent.selected",
        "evt_switch",
        10,
        r#","agent":"plan""#,
    )
    .await;
    assert_eq!(service.skills(&id(), &[]).unwrap(), statuses(&service, &[]));
}

#[compio::test]
async fn reference_activation_derives_active_status_with_inbound_outbound_and_instruction_conflicts()
 {
    let store = support::store();
    let service = Service::new(store.client());
    activate(
        &service,
        "evt_a",
        1,
        "alpha",
        r#","conflicts":{"skills":["beta","alpha"],"instructions":["core/decision-input"]}"#,
    )
    .await;
    activate(&service, "evt_b", 2, "beta", "").await;
    activate(
        &service,
        "evt_c",
        3,
        "gamma",
        r#","conflicts":{"skills":["missing"],"instructions":[]}"#,
    )
    .await;

    let all = statuses(&service, &["core/decision-input"]);
    assert_eq!(all.len(), 3);
    let alpha = find(&all, "alpha");
    assert_eq!(alpha.activated_by.as_str(), Some("reference"));
    assert_eq!(
        alpha.activation_message_id.as_lossless().as_str(),
        Some("msg_a")
    );
    assert_eq!(alpha.content.as_str(), Some("alpha body"));
    assert_eq!(
        names(alpha),
        [
            ("skill".into(), "beta".into()),
            ("instruction".into(), "core/decision-input".into())
        ]
    );
    assert_eq!(
        names(find(&all, "beta")),
        [("skill".into(), "alpha".into())]
    );
    assert!(names(find(&all, "gamma")).is_empty());
    assert!(
        names(find(&statuses(&service, &[]), "alpha"))
            .iter()
            .all(|(kind, _)| kind == "skill")
    );
}

#[compio::test]
async fn explicit_deactivation_marks_the_skill_and_assistant_activation_holders_inactive() {
    let store = support::store();
    let service = Service::new(store.client());
    activate(&service, "evt_a", 1, "alpha", "").await;
    skill_tool(
        &service,
        "tool",
        5,
        "beta",
        r#"{"name":"beta name","directory":"/skills/beta","output":"beta body","conflicts":{"skills":["alpha"],"instructions":[]}}"#,
    )
    .await;
    let both = statuses(&service, &[]);
    assert_eq!(
        names(find(&both, "alpha")),
        [("skill".into(), "beta".into())]
    );
    assert_eq!(find(&both, "beta").activated_by.as_str(), Some("tool"));

    publish(
        &service,
        "session.skill.deactivated",
        "evt_off_a",
        10,
        r#","id":"alpha","activationMessageID":"msg_a","reason":"conflict_resolved""#,
    )
    .await;
    publish(
        &service,
        "session.skill.deactivated",
        "evt_off_b",
        11,
        r#","id":"beta","activationMessageID":"msg_tool","reason":"conflict_resolved""#,
    )
    .await;
    let after = statuses(&service, &[]);
    assert_eq!(reason(find(&after, "alpha")), Some("conflict_resolved"));
    assert_eq!(reason(find(&after, "beta")), Some("conflict_resolved"));
    assert!(after.iter().all(|status| status.conflicts.is_empty()));
}

#[compio::test]
async fn deactivation_naming_a_missing_or_foreign_activation_changes_nothing() {
    let store = support::store();
    let service = Service::new(store.client());
    activate(&service, "evt_a", 1, "alpha", "").await;
    publish(
        &service,
        "session.skill.deactivated",
        "evt_off",
        2,
        r#","id":"alpha","activationMessageID":"msg_missing","reason":"conflict_resolved""#,
    )
    .await;
    assert_eq!(reason(find(&statuses(&service, &[]), "alpha")), None);
}

#[compio::test]
async fn already_active_tool_loads_never_register_as_a_new_activation() {
    let store = support::store();
    let service = Service::new(store.client());
    skill_tool(
        &service,
        "first",
        1,
        "alpha",
        r#"{"name":"alpha name","directory":"/skills/alpha","output":"first body"}"#,
    )
    .await;
    skill_tool(
        &service,
        "second",
        10,
        "alpha",
        r#"{"name":"alpha name","directory":"/skills/alpha","output":"second body","alreadyActive":true}"#,
    )
    .await;
    skill_tool(
        &service,
        "malformed",
        20,
        "beta",
        r#"{"name":"beta name","output":"missing directory"}"#,
    )
    .await;
    let all = statuses(&service, &[]);
    assert_eq!(all.len(), 1);
    let alpha = find(&all, "alpha");
    assert_eq!(
        alpha.activation_message_id.as_lossless().as_str(),
        Some("msg_first")
    );
    assert_eq!(alpha.content.as_str(), Some("first body"));
}

#[compio::test]
async fn agent_switch_and_completed_compaction_deactivate_with_distinct_reasons_and_reactivation_wins()
 {
    let store = support::store();
    let service = Service::new(store.client());
    activate(&service, "evt_a", 1, "alpha", "").await;
    activate(&service, "evt_b", 2, "beta", "").await;
    publish(
        &service,
        "session.agent.selected",
        "evt_switch",
        3,
        r#","agent":"plan""#,
    )
    .await;
    let switched = statuses(&service, &[]);
    assert_eq!(reason(find(&switched, "alpha")), Some("agent_switched"));
    assert_eq!(reason(find(&switched, "beta")), Some("agent_switched"));

    activate(&service, "evt_a2", 4, "alpha", "").await;
    assert_eq!(reason(find(&statuses(&service, &[]), "alpha")), None);
    assert_eq!(
        reason(find(&statuses(&service, &[]), "beta")),
        Some("agent_switched")
    );

    let compaction = |status: &str, seq: i64| {
        Message {
            id: format!("msg_compaction_{seq}").into(),
            session_id: "ses_one".into(),
            type_: "compaction".into(),
            seq,
            time_created: seq,
            time_updated: seq,
            data: parse_json(&format!(
                r#"{{"time":{{"created":{seq}}},"reason":"manual","status":"{status}","summary":"s","recent":"r"}}"#
            ))
            .unwrap(),
        }
        .info()
        .unwrap()
    };
    let mut messages = service.transcript(&id()).unwrap();
    messages.push(compaction("running", 100));
    assert_eq!(
        reason(find(&skill_status::list(&messages, &[]), "alpha")),
        None
    );
    messages.push(compaction("completed", 101));
    let compacted = skill_status::list(&messages, &[]);
    assert_eq!(reason(find(&compacted, "alpha")), Some("compacted"));
    assert_eq!(reason(find(&compacted, "beta")), Some("compacted"));
    assert!(compacted.iter().all(|status| status.conflicts.is_empty()));
}

#[compio::test]
async fn mcp_activation_returns_the_held_entry_only_for_an_active_tool_activation() {
    let store = support::store();
    let service = Service::new(store.client());
    let entry = r#"{"server":"docs","uri":"skill://docs/SKILL.md","frontmatter":{"name":"docs","description":"Docs"},"resources":[]}"#;
    skill_tool(
        &service,
        "mcp",
        1,
        "docs",
        &format!(r#"{{"name":"docs","directory":"/mcp/docs","output":"body","entry":{entry}}}"#),
    )
    .await;
    activate(&service, "evt_ref", 10, "local", "").await;
    let messages: Vec<session_message::Info> = service.transcript(&id()).unwrap();
    let docs = LosslessString::from("docs");
    let held = skill_status::mcp_activation(&messages, &docs).unwrap();
    assert_eq!(held.entry.uri.as_str(), Some("skill://docs/SKILL.md"));
    assert_eq!(
        held.status.activation_message_id.as_lossless().as_str(),
        Some("msg_mcp")
    );
    assert!(skill_status::mcp_activation(&messages, &"local".into()).is_none());
    assert!(skill_status::mcp_activation(&messages, &"absent".into()).is_none());

    publish(
        &service,
        "session.agent.selected",
        "evt_switch",
        20,
        r#","agent":"plan""#,
    )
    .await;
    assert!(skill_status::mcp_activation(&service.transcript(&id()).unwrap(), &docs).is_none());
}

fn held_message(id: &str, kind: &str, seq: i64, data: &str) -> session_message::Info {
    Message {
        id: id.into(),
        session_id: "ses_one".into(),
        type_: kind.into(),
        seq,
        time_created: seq,
        time_updated: seq,
        data: parse_json(data).unwrap(),
    }
    .info()
    .unwrap()
}

fn held_tool(id: &str, seq: i64, structured: &str) -> session_message::Info {
    held_message(
        id,
        "assistant",
        seq,
        &format!(
            r#"{{"time":{{"created":0}},"agent":"build","model":{{"providerID":"local","id":"test"}},"content":[{{"type":"tool","id":"call_{id}","name":"skill","state":{{"status":"completed","input":{{"id":"effect"}},"content":[],"structured":{structured}}},"time":{{"created":0}}}}]}}"#
        ),
    )
}

fn held_skill(id: &str, seq: i64, extra: &str) -> session_message::Info {
    held_message(
        id,
        "skill",
        seq,
        &format!(
            r#"{{"time":{{"created":0}},"skill":"effect","name":"Effect","text":"guidance"{extra}}}"#
        ),
    )
}

fn held_directory(messages: &[session_message::Info]) -> Option<String> {
    skill_status::local_activation(messages, &"effect".into())
        .and_then(|activation| activation.directory.as_str().map(str::to_owned))
}

#[test]
fn local_activation_holds_directories_across_direct_nested_duplicate_and_explicit_receipts() {
    let loaded = held_tool(
        "msg_held",
        1,
        r#"{"name":"Effect","directory":"/skills","output":"guidance"}"#,
    );
    let duplicate = held_tool(
        "msg_duplicate",
        2,
        r#"{"name":"Effect","directory":"/replacement","output":"duplicate","alreadyActive":true}"#,
    );
    assert_eq!(held_directory(&[loaded, duplicate]), Some("/skills".into()));

    let nested = held_message(
        "msg_nested",
        "assistant",
        3,
        r#"{"time":{"created":0},"agent":"build","model":{"providerID":"local","id":"test"},"content":[{"type":"tool","id":"outer","name":"execute","state":{"status":"completed","input":{},"content":[],"structured":{"toolCalls":[{"id":"first","name":"skill","status":"completed","input":{"id":"effect"},"structured":{"name":"Effect","directory":"/first","output":"first"}},{"id":"latest","name":"skill","status":"completed","input":{"id":"effect"},"structured":{"name":"Effect","directory":"/latest","output":"latest"}},{"id":"duplicate","name":"skill","status":"completed","input":{"id":"effect"},"structured":{"name":"Effect","directory":"/replacement","output":"duplicate","alreadyActive":true}}]}},"time":{"created":0}}]}"#,
    );
    assert_eq!(held_directory(&[nested]), Some("/latest".into()));

    let explicit = held_skill("msg_explicit", 4, r#","directory":"/explicit""#);
    assert_eq!(
        held_directory(std::slice::from_ref(&explicit)),
        Some("/explicit".into())
    );
    let roundtrip = session_message::Info::decode(&explicit.encode()).unwrap();
    assert_eq!(held_directory(&[roundtrip]), Some("/explicit".into()));

    let historical = held_message(
        "msg_historical",
        "skill",
        5,
        r#"{"time":{"created":0},"skill":"effect","name":"Effect","text":"Base directory for this skill: /untrusted"}"#,
    );
    let JsonValue::Object(encoded) = historical.encode() else {
        panic!("skill message encodes an object")
    };
    assert!(encoded.get(&"directory".into()).is_none());
    assert_eq!(held_directory(&[historical]), None);

    for extra in [
        "",
        r#","directory":"""#,
        r#","directory":"relative""#,
        ",\"directory\":\"\\u0000bad\"",
    ] {
        assert_eq!(
            held_directory(&[held_skill("msg_unproven", 6, extra)]),
            None,
            "{extra}"
        );
    }

    let compacted = held_message(
        "msg_compacted",
        "compaction",
        7,
        r#"{"time":{"created":7},"reason":"manual","status":"completed","summary":"s","recent":"r"}"#,
    );
    assert_eq!(held_directory(&[explicit.clone(), compacted]), None);
    let switched = held_message(
        "msg_switched",
        "agent-switched",
        8,
        r#"{"time":{"created":8},"agent":"other"}"#,
    );
    assert_eq!(held_directory(&[explicit.clone(), switched]), None);
    let deactivated = held_skill(
        "msg_deactivated",
        9,
        r#","directory":"/explicit","skillDeactivations":[{"skill":"effect","reason":"conflict_resolved"}]"#,
    );
    assert_eq!(held_directory(&[deactivated]), None);
}

#[compio::test]
async fn compaction_v2_does_not_mark_uncovered_skills_between_covered_through_and_admitted_seq_as_compacted()
 {
    use ycoding_core::{
        instructions,
        session::{
            compaction_job::{AdmitInput, EndInput, Lease, Target},
            context_manifest::parse_manifest,
        },
    };
    use ycoding_schema::{ObjectEncoder, schema::NonNegativeInt, session_compaction};
    use ycoding_store::{
        KeyPart,
        session::{
            ContextState, ContextStateTable, MessageTable, Revision, RevisionTable,
            reserve_sequence,
        },
        tuple_key,
    };

    let store = support::store();
    let service = Service::new(store.client());
    store
        .submit(|tx| {
            RevisionTable::insert(
                tx,
                &Revision {
                    session_id: "ses_one".into(),
                    revision: 0,
                    parent_revision: None,
                    manifest_digest: None,
                    covered_through_message_id: None,
                    covered_through_seq: None,
                    activation_event_id: None,
                    activation_sequence: None,
                    time_created: 0,
                },
            )?;
            ContextStateTable::insert(
                tx,
                &ContextState {
                    session_id: "ses_one".into(),
                    status: "active".into(),
                    revision: 0,
                    manifest_digest: None,
                    covered_through_message_id: None,
                    covered_through_seq: None,
                    activated_event_id: None,
                    time_activated: None,
                    error_code: None,
                },
            )?;
            reserve_sequence(tx, &"ses_one".into(), 2)
        })
        .unwrap()
        .await
        .unwrap();

    activate(&service, "evt_covered_skill", 3, "covered-skill", "").await;

    store
        .submit(|tx| reserve_sequence(tx, &"ses_one".into(), 4))
        .unwrap()
        .await
        .unwrap();
    publish(
        &service,
        "session.synthetic",
        "evt_covered_boundary",
        5,
        r#","text":"Covered boundary message""#,
    )
    .await;

    store
        .submit(|tx| reserve_sequence(tx, &"ses_one".into(), 7))
        .unwrap()
        .await
        .unwrap();
    activate(&service, "evt_uncovered_skill", 8, "uncovered-skill", "").await;

    let covered_row = store
        .snapshot()
        .unwrap()
        .get::<MessageTable>(&tuple_key(&[KeyPart::String(
            &"msg_covered_boundary".into(),
        )]))
        .unwrap()
        .unwrap();
    assert_eq!(covered_row.seq, 5);
    let uncovered_row = store
        .snapshot()
        .unwrap()
        .get::<MessageTable>(&tuple_key(&[KeyPart::String(
            &"msg_uncovered_skill".into(),
        )]))
        .unwrap()
        .unwrap();
    assert_eq!(uncovered_row.seq, 8);

    store
        .submit(|tx| reserve_sequence(tx, &"ses_one".into(), 9))
        .unwrap()
        .await
        .unwrap();
    let covered_id = session_message::Id::new("msg_covered_boundary").unwrap();
    let job = service
        .compaction_admit(
            AdmitInput {
                id: None,
                session: id(),
                trigger: session_compaction::Trigger::Manual,
                requested_through_message: covered_id.clone(),
                requested_through_seq: 5,
                base_context_revision: 0,
                target_max_input_tokens: 1_000,
                config_digest: "c".repeat(64),
                pressure: None,
            },
            10,
        )
        .await
        .unwrap();
    let job_id = session_compaction::Id::decode(&JsonValue::String(job.id.clone())).unwrap();
    service
        .compaction_claim(
            Target::Job(job_id.clone()),
            Lease {
                owner: "owner".into(),
                now: 11,
                expires_at: 60_000,
            },
        )
        .await
        .unwrap()
        .unwrap();

    let covered = ObjectEncoder::new()
        .field("messageID", "msg_covered_boundary")
        .field("seq", &5.0)
        .finish();
    let manifest = ObjectEncoder::new()
        .field("schemaVersion", &1.0)
        .field("baseContextRevision", &0.0)
        .field("coveredThrough", &covered)
        .field("protectedState", &JsonValue::Array(vec![]))
        .field("exclusions", &JsonValue::Array(vec![]))
        .field("inputTokens", &1_000.0)
        .field("retainedTokens", &100.0)
        .field(
            "summary",
            &ObjectEncoder::new()
                .field("text", "Summary through seq 5")
                .field("coveredThrough", &covered)
                .field("digest", &instructions::hash(&covered_row.data).encode())
                .finish(),
        )
        .finish();

    service
        .compaction_end(EndInput {
            basis: None,
            fence: None,
            id: job_id,
            owner: "owner".into(),
            manifest: parse_manifest(&manifest).unwrap(),
            revision: 1,
            boundary: session_compaction::Boundary {
                message_id: covered_id,
                seq: NonNegativeInt::new(5).unwrap(),
            },
            metrics: session_compaction::Metrics {
                excluded_messages: NonNegativeInt::new(2).unwrap(),
                excluded_parts: NonNegativeInt::new(0).unwrap(),
                input_tokens: NonNegativeInt::new(1_000).unwrap(),
                retained_tokens: NonNegativeInt::new(100).unwrap(),
            },
            now: 12,
        })
        .await
        .unwrap();

    let compaction_rows: Vec<Message> = store
        .snapshot()
        .unwrap()
        .scan::<MessageTable>(std::ops::Bound::Unbounded, std::ops::Bound::Unbounded, 100)
        .unwrap()
        .into_iter()
        .filter(|row| row.type_.as_str() == Some("compaction"))
        .collect();
    assert_eq!(compaction_rows.len(), 1);
    assert_eq!(compaction_rows[0].seq, 10);

    let skills = service.skills(&id(), &[]).unwrap();
    assert_eq!(reason(find(&skills, "covered-skill")), Some("compacted"));
    assert_eq!(find(&skills, "uncovered-skill").state, State::Active);
}

#[compio::test]
async fn compaction_v2_tail_retention_keeps_retained_tail_skills_active() {
    use ycoding_core::{
        instructions,
        session::{
            compaction_job::{AdmitInput, EndInput, Lease, Target},
            context_manifest::parse_manifest,
        },
    };
    use ycoding_schema::{ObjectEncoder, schema::NonNegativeInt, session_compaction};
    use ycoding_store::{
        KeyPart,
        session::{
            ContextState, ContextStateTable, MessageTable, Revision, RevisionTable,
            reserve_sequence,
        },
        tuple_key,
    };

    let store = support::store();
    let service = Service::new(store.client());
    store
        .submit(|tx| {
            RevisionTable::insert(
                tx,
                &Revision {
                    session_id: "ses_one".into(),
                    revision: 0,
                    parent_revision: None,
                    manifest_digest: None,
                    covered_through_message_id: None,
                    covered_through_seq: None,
                    activation_event_id: None,
                    activation_sequence: None,
                    time_created: 0,
                },
            )?;
            ContextStateTable::insert(
                tx,
                &ContextState {
                    session_id: "ses_one".into(),
                    status: "active".into(),
                    revision: 0,
                    manifest_digest: None,
                    covered_through_message_id: None,
                    covered_through_seq: None,
                    activated_event_id: None,
                    time_activated: None,
                    error_code: None,
                },
            )?;
            reserve_sequence(tx, &"ses_one".into(), 2)
        })
        .unwrap()
        .await
        .unwrap();

    activate(&service, "evt_covered_skill", 3, "covered-skill", "").await;
    publish(
        &service,
        "session.synthetic",
        "evt_summary_boundary",
        4,
        r#","text":"Summary boundary message""#,
    )
    .await;
    activate(&service, "evt_tail_skill", 5, "tail-skill", "").await;
    publish(
        &service,
        "session.synthetic",
        "evt_manifest_boundary",
        6,
        r#","text":"Manifest boundary message""#,
    )
    .await;

    let summary_row = store
        .snapshot()
        .unwrap()
        .get::<MessageTable>(&tuple_key(&[KeyPart::String(
            &"msg_summary_boundary".into(),
        )]))
        .unwrap()
        .unwrap();
    let manifest_row = store
        .snapshot()
        .unwrap()
        .get::<MessageTable>(&tuple_key(&[KeyPart::String(
            &"msg_manifest_boundary".into(),
        )]))
        .unwrap()
        .unwrap();
    assert_eq!(summary_row.seq, 4);
    assert_eq!(manifest_row.seq, 6);

    let manifest_id = session_message::Id::new("msg_manifest_boundary").unwrap();
    let job = service
        .compaction_admit(
            AdmitInput {
                id: None,
                session: id(),
                trigger: session_compaction::Trigger::Automatic,
                requested_through_message: manifest_id.clone(),
                requested_through_seq: 6,
                base_context_revision: 0,
                target_max_input_tokens: 1_000,
                config_digest: "c".repeat(64),
                pressure: None,
            },
            10,
        )
        .await
        .unwrap();
    let job_id = session_compaction::Id::decode(&JsonValue::String(job.id.clone())).unwrap();
    service
        .compaction_claim(
            Target::Job(job_id.clone()),
            Lease {
                owner: "owner".into(),
                now: 11,
                expires_at: 60_000,
            },
        )
        .await
        .unwrap()
        .unwrap();

    let manifest_covered = ObjectEncoder::new()
        .field("messageID", "msg_manifest_boundary")
        .field("seq", &6.0)
        .finish();
    let summary_covered = ObjectEncoder::new()
        .field("messageID", "msg_summary_boundary")
        .field("seq", &4.0)
        .finish();
    let manifest = ObjectEncoder::new()
        .field("schemaVersion", &1.0)
        .field("baseContextRevision", &0.0)
        .field("coveredThrough", &manifest_covered)
        .field("protectedState", &JsonValue::Array(vec![]))
        .field("exclusions", &JsonValue::Array(vec![]))
        .field("inputTokens", &1_000.0)
        .field("retainedTokens", &300.0)
        .field(
            "summary",
            &ObjectEncoder::new()
                .field("text", "Summary through seq 4")
                .field("coveredThrough", &summary_covered)
                .field("digest", &instructions::hash(&summary_row.data).encode())
                .finish(),
        )
        .finish();

    service
        .compaction_end(EndInput {
            basis: None,
            fence: None,
            id: job_id,
            owner: "owner".into(),
            manifest: parse_manifest(&manifest).unwrap(),
            revision: 1,
            boundary: session_compaction::Boundary {
                message_id: manifest_id,
                seq: NonNegativeInt::new(6).unwrap(),
            },
            metrics: session_compaction::Metrics {
                excluded_messages: NonNegativeInt::new(2).unwrap(),
                excluded_parts: NonNegativeInt::new(0).unwrap(),
                input_tokens: NonNegativeInt::new(1_000).unwrap(),
                retained_tokens: NonNegativeInt::new(300).unwrap(),
            },
            now: 12,
        })
        .await
        .unwrap();

    let read = store.read_statement(usize::MAX);
    let reader = Service::new(read.client().clone());
    let skills = reader.skills_async(&id(), &[]).await.unwrap();
    assert_eq!(reader.skills(&id(), &[]).unwrap(), skills);
    assert_eq!(reason(find(&skills, "covered-skill")), Some("compacted"));
    assert_eq!(find(&skills, "tail-skill").state, State::Active);
    assert!(
        read.usage().rows <= skills.len(),
        "cold query reconstructed compaction lineage: {} rows",
        read.usage().rows
    );

    use ycoding_store::session::ManifestTable;
    let revision_key = tuple_key(&[KeyPart::String(&"ses_one".into()), KeyPart::I64(1)]);
    let revision = store
        .snapshot()
        .unwrap()
        .get::<RevisionTable>(&revision_key)
        .unwrap()
        .unwrap();
    let manifest_key = tuple_key(&[KeyPart::String(revision.manifest_digest.as_ref().unwrap())]);
    let blob = store
        .submit(move |tx| {
            let blob = tx.get::<ManifestTable>(&manifest_key)?.unwrap();
            tx.delete::<ManifestTable>(&manifest_key)?;
            Ok(blob)
        })
        .unwrap()
        .await
        .unwrap();
    let fallback = service.skills(&id(), &[]).unwrap();
    assert_eq!(reason(find(&fallback, "tail-skill")), Some("compacted"));
    store
        .submit(move |tx| ManifestTable::insert(tx, &blob))
        .unwrap()
        .await
        .unwrap();
    assert_eq!(service.skills(&id(), &[]).unwrap(), skills);
    store
        .submit(move |tx| tx.delete::<RevisionTable>(&revision_key))
        .unwrap()
        .await
        .unwrap();
    assert_eq!(service.skills(&id(), &[]).unwrap(), fallback);
}

#[test]
fn large_cold_skill_roster_seeks_past_superseded_holders() {
    use ycoding_store::session::MessageTable;
    let store = support::store();
    store.submit(|tx| {
        for other in 0..20 {
            let owner = format!("ses_bystander_{other}");
            ycoding_store::session::SessionTable::insert(tx, &support::record(&owner))?;
            MessageTable::insert(tx, &Message {
                id: format!("msg_other_{other}").into(), session_id: owner.into(),
                type_: "skill".into(), seq: 1, time_created: 1, time_updated: 1,
                data: parse_json(r#"{"skill":"alpha","name":"alpha","text":"other","time":{"created":1}}"#).unwrap(),
            })?;
        }
        for seq in 0..1200 {
            MessageTable::insert(tx, &Message {
                id: format!("msg_repeat_{seq}").into(), session_id: "ses_one".into(),
                type_: "skill".into(), seq, time_created: seq, time_updated: seq,
                data: parse_json(&format!(r#"{{"skill":"alpha","name":"alpha","text":"body {seq}","time":{{"created":1}}}}"#)).unwrap(),
            })?;
        }
        Ok(())
    }).unwrap().wait().unwrap();
    let owner = Service::new(store.client());
    let read = store.read_statement(usize::MAX);
    let service = Service::new(read.client().clone());
    let before = read.usage().rows;
    let skills = service.skills(&id(), &[]).unwrap();
    let rows = read.usage().rows - before;
    eprintln!("cold holders=1200 rows={rows}");
    assert_eq!(skills.len(), 1);
    assert_eq!(skills[0].content.as_str(), Some("body 1199"));
    assert!(rows <= 8, "cold roster read {rows} rows");
    assert_eq!(skills, owner.skills(&id(), &[]).unwrap());
}
