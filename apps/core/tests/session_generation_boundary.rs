use ycoding_core::session::store::Service;
use ycoding_schema::{
    DomainDecode, model, parse_json, session, session_cache_diagnostics::GenerationSpeedHistory,
    session_message, session_revert,
};
use ycoding_store::{
    Store,
    resources::{Request, RequestTable},
    session::{Document, Message, MessageTable, SessionTable},
};

#[path = "session_support/mod.rs"]
mod support;

const SECOND_NS: u64 = 1_000_000_000;

fn model_ref(provider: &str, id: &str) -> model::Ref {
    model::Ref::decode(
        &parse_json(&format!(r#"{{"providerID":"{provider}","id":"{id}"}}"#)).unwrap(),
    )
    .unwrap()
}

fn tested() -> model::Ref {
    model_ref("local", "test")
}

fn other() -> model::Ref {
    model_ref("local", "other")
}

fn id(value: &str) -> session::Id {
    session::Id::new(value).unwrap()
}

fn names(values: &[&str]) -> std::collections::BTreeSet<ycoding_schema::LosslessString> {
    values.iter().map(|value| (*value).into()).collect()
}

fn message_id(value: &str) -> session_message::Id {
    session_message::Id::new(value).unwrap()
}

fn session_row(store: &Store, session: &str, selected: &model::Ref, revert: Option<&str>) {
    let mut row = support::record(session);
    row.model = Some(Document::from_domain(selected).unwrap());
    row.revert = revert.map(|boundary| {
        Document::from_domain(&session_revert::Revert {
            message_id: message_id(boundary),
            snapshot: None,
            files: None,
            skipped: None,
        })
        .unwrap()
    });
    store
        .submit(move |tx| SessionTable::insert(tx, &row))
        .unwrap()
        .wait()
        .unwrap();
}

fn message(store: &Store, session: &str, name: &str, type_: &str, seq: i64, model: &str) {
    let data = if type_ == "assistant" {
        format!(
            r#"{{"time":{{"created":1}},"agent":"build","model":{{"providerID":"local","id":"{model}"}},"content":[],"tokens":{{"input":10,"output":2,"reasoning":1,"cache":{{"read":3,"write":4}}}}}}"#
        )
    } else {
        r#"{"text":"user","time":{"created":1}}"#.to_string()
    };
    let row = Message {
        id: format!("msg_{session}_{name}").as_str().into(),
        session_id: session.into(),
        type_: type_.into(),
        seq,
        time_created: 1,
        time_updated: 1,
        data: parse_json(&data).unwrap(),
    };
    store
        .submit(move |tx| MessageTable::insert(tx, &row))
        .unwrap()
        .wait()
        .unwrap();
}

struct Step<'a> {
    session: &'a str,
    ordinal: i64,
    assistant: Option<&'a str>,
    source: &'a str,
    model: model::Ref,
    timing: Option<String>,
}

fn timing(tokens: u64) -> Option<String> {
    Some(format!(
        r#"{{"generatedTokens":{tokens},"observedGenerationDurationNs":{SECOND_NS}}}"#
    ))
}

impl<'a> Step<'a> {
    fn new(session: &'a str, ordinal: i64, assistant: &'a str, tokens: u64) -> Self {
        Self {
            session,
            ordinal,
            assistant: Some(assistant),
            source: "step",
            model: tested(),
            timing: timing(tokens),
        }
    }

    fn row(self) -> Request {
        Request {
            id: format!("prq_{}_{}", self.session, self.ordinal)
                .as_str()
                .into(),
            session_id: self.session.into(),
            input_id: None,
            assistant_message_id: self
                .assistant
                .map(|name| format!("msg_{}_{name}", self.session).as_str().into()),
            connection_identity_digest: None,
            source: self.source.into(),
            agent: "build".into(),
            model: Document::from_domain(&self.model).unwrap(),
            route_id: "test".into(),
            prompt_cache_key: format!("cachekey-{}", self.ordinal).as_str().into(),
            system_digest: "system".into(),
            tool_digest: "tools".into(),
            request: self.ordinal,
            attempts: 1,
            invalidation: "first-request".into(),
            continuation: "full".into(),
            usage_reported: Some(1),
            cache_read_reported: None,
            cache_write_reported: None,
            timing: self
                .timing
                .as_deref()
                .map(|value| Document::new(parse_json(value).unwrap()).unwrap()),
            cost: None,
            tokens: Document::new(
                parse_json(r#"{"input":1,"output":0,"reasoning":0,"cache":{"read":0,"write":0}}"#)
                    .unwrap(),
            )
            .unwrap(),
            time_created: self.ordinal,
            usage_anchor: None,
            outcome: None,
        }
    }

    fn insert(self, store: &Store) {
        let row = self.row();
        store
            .submit(move |tx| RequestTable::insert(tx, &row))
            .unwrap()
            .wait()
            .unwrap();
    }
}

/// Seq 0 `a0` (100 tok/s), seq 1 `a1` (200), seq 2 user `boundary`, seq 3 `a3` (400).
fn timeline(store: &Store, session: &str, selected: &model::Ref, revert: Option<&str>) {
    session_row(store, session, selected, revert);
    message(store, session, "a0", "assistant", 0, "test");
    message(store, session, "a1", "assistant", 1, "test");
    message(store, session, "boundary", "user", 2, "test");
    message(store, session, "a3", "assistant", 3, "test");
    Step::new(session, 1, "a0", 100).insert(store);
    Step::new(session, 2, "a1", 200).insert(store);
    Step::new(session, 3, "a3", 400).insert(store);
}

fn speed(service: &Service, session: &str, boundary: Option<&str>) -> GenerationSpeedHistory {
    service
        .diagnostics(
            &id(session),
            boundary.map(message_id).as_ref(),
            &ycoding_core::generation_activity::Service::new(0, 0),
        )
        .unwrap()
        .unwrap()
        .generation_speed
        .unwrap()
}

fn tokens(history: &GenerationSpeedHistory) -> Vec<i64> {
    history
        .recent
        .iter()
        .map(|sample| sample.tokens.get())
        .collect()
}

#[test]
fn cqrs_diagnostics_reuse_only_the_matching_owner_and_recheck_compaction() {
    use ycoding_store::resources::{Usage, UsageTable};

    let store = support::store();
    let service = Service::new(store.client());
    let activity = ycoding_core::generation_activity::Service::new(0, 0);
    timeline(&store, "ses_gen", &tested(), None);
    let session = id("ses_gen");
    let current = || service.current_diagnostics(&session, &activity).unwrap();
    let first = current().unwrap();
    assert_eq!(
        tokens(first.generation_speed.as_ref().unwrap()),
        [100, 200, 400]
    );
    let usage = |owner: &str, logical| Usage {
        session_id: owner.into(),
        model_key: "test".into(),
        model: Document::from_domain(&tested()).unwrap(),
        logical,
        physical: logical,
        helpers: 0,
        continued: 0,
        fallback: 0,
        cost: None,
        input: 1,
        output: 2,
        reasoning: 0,
        cache_read: 0,
        cache_write: 0,
    };
    let unrelated = usage("ses_two", 1);
    store
        .submit(move |tx| UsageTable::insert(tx, &unrelated))
        .unwrap()
        .wait()
        .unwrap();
    Step::new("ses_two", 1, "other", 99).insert(&store);
    message(&store, "ses_two", "other", "assistant", 0, "test");
    let pins = std::iter::repeat_with(|| store.snapshot())
        .map_while(Result::ok)
        .collect::<Vec<_>>();
    let reused = service.current_diagnostics(&session, &activity);
    drop(pins);
    assert_eq!(
        reused.expect("unrelated write evicted diagnostics"),
        Some(first)
    );
    let own = usage("ses_gen", 3);
    store
        .submit(move |tx| UsageTable::insert(tx, &own))
        .unwrap()
        .wait()
        .unwrap();
    assert_eq!(current().unwrap().requests.unwrap().logical.get(), 3);
    store
        .submit(|tx| RequestTable::put(tx, &Step::new("ses_gen", 3, "a3", 500).row()))
        .unwrap()
        .wait()
        .unwrap();
    assert_eq!(
        tokens(&current().unwrap().generation_speed.unwrap()),
        [100, 200, 500]
    );
    let marker = Message {
        id: "msg_compact".into(), session_id: "ses_gen".into(), type_: "compaction".into(),
        seq: 4, time_created: 4, time_updated: 4,
        data: parse_json(r#"{"status":"completed","reason":"manual","summary":"s","recent":"r","time":{"created":4}}"#).unwrap(),
    };
    store
        .submit(move |tx| MessageTable::insert(tx, &marker))
        .unwrap()
        .wait()
        .unwrap();
    assert!(current().is_none());
    message(&store, "ses_gen", "new", "assistant", 5, "other");
    assert_eq!(current().unwrap().model, other());
    store
        .submit(|tx| ycoding_store::session::delete(tx, &"ses_gen".into()))
        .unwrap()
        .wait()
        .unwrap();
    assert!(current().is_none());
}

#[test]
fn final_review_provider_accounts_never_mix_atomic_request_deletions() {
    use std::{
        sync::{Mutex, mpsc},
        time::Duration,
    };
    use ycoding_store::TableSpec;

    let store = support::store();
    let mut a = Step::new("ses_one", 1, "a", 100).row();
    let mut b = Step::new("ses_one", 2, "b", 100).row();
    a.connection_identity_digest = Some("synthetic-a".into());
    b.connection_identity_digest = a.connection_identity_digest.clone();
    let keys = [RequestTable::primary_key(&a), RequestTable::primary_key(&b)];
    let mut dirty = a.clone();
    dirty.attempts += 1;
    store
        .submit(move |tx| {
            RequestTable::insert(tx, &a)?;
            RequestTable::insert(tx, &b)
        })
        .unwrap()
        .wait()
        .unwrap();
    let (entered, observed) = mpsc::channel();
    let (release, held) = mpsc::channel();
    let held = Mutex::new(held);
    let _observation = store.observe_projections(move |_, keys, _, _| {
        if keys
            .iter()
            .filter(|(name, _)| *name == RequestTable::NAME)
            .count()
            < 2
        {
            return true;
        }
        entered.send(()).unwrap();
        let _ = held.lock().unwrap().recv_timeout(Duration::from_secs(5));
        false
    });
    let sessions = Service::new(store.client());
    let owner = id("ses_one");
    let asked = names(&["msg_ses_one_a", "msg_ses_one_b"]);
    let both = sessions
        .provider_accounts(&owner, "synthetic-a", &asked)
        .unwrap();
    assert_eq!(
        both,
        ["msg_ses_one_a".into(), "msg_ses_one_b".into()].into()
    );
    store
        .submit(move |tx| RequestTable::put(tx, &dirty))
        .unwrap()
        .wait()
        .unwrap();
    let deleted = store
        .submit(move |tx| {
            for key in keys {
                RequestTable::delete(tx, &key)?;
            }
            Ok(())
        })
        .unwrap();
    observed.recv_timeout(Duration::from_secs(5)).unwrap();
    let during = sessions.provider_accounts(&owner, "synthetic-a", &asked);
    release.send(()).unwrap();
    deleted.wait().unwrap();
    let during = during.unwrap();
    assert!(
        during.is_empty() || during == both,
        "mixed request snapshots: {during:?}"
    );
    assert!(
        sessions
            .provider_accounts(&owner, "synthetic-a", &asked)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn provider_accounts_read_one_row_for_each_asked_message_at_any_request_count() {
    use ycoding_store::TableSpec;

    let store = support::store();
    let owner = id("ses_one");
    let seed = |start: i64, end: i64| {
        store
            .submit(move |tx| {
                for n in start..=end {
                    let selected = n == end;
                    let mut request =
                        Step::new("ses_one", n, if selected { "match" } else { "other" }, 10).row();
                    request.connection_identity_digest =
                        Some(if selected { "match" } else { "other" }.into());
                    RequestTable::insert(tx, &request)?;
                }
                Ok(())
            })
            .unwrap()
            .wait()
            .unwrap();
    };
    seed(1, 257);
    let owner_service = Service::new(store.client());
    let asked = names(&["msg_ses_one_match", "msg_ses_one_unknown"]);
    let reads = store.read_statement(usize::MAX);
    let reader = Service::new(reads.client().clone());
    let query = || reader.provider_accounts(&owner, "match", &asked).unwrap();
    let expected = std::collections::BTreeSet::from([ycoding_schema::LosslessString::from(
        "msg_ses_one_match",
    )]);
    assert_eq!(query(), expected);
    let cold = reads.usage();
    seed(258, 386);
    assert_eq!(query(), expected);
    let after = reads.usage();
    for n in [257, 386] {
        let key = RequestTable::primary_key(&Step::new("ses_one", n, "match", 10).row());
        store
            .submit(move |tx| RequestTable::delete(tx, &key))
            .unwrap()
            .wait()
            .unwrap();
        assert_eq!(
            owner_service
                .provider_accounts(&owner, "match", &asked)
                .unwrap()
                .is_empty(),
            n == 386
        );
    }
    eprintln!("provider accounts cold={cold:?} after 129 changes={after:?}");
    assert!(
        !after.tables.contains_key(RequestTable::NAME),
        "account lookup decoded provider request history"
    );
    assert_eq!(
        after.work,
        2 * cold.work,
        "unrelated request work: {after:?}"
    );
    assert!(cold.work <= 4, "unrelated request work: {cold:?}");
}

#[test]
fn review_cqrs_provider_account_updates_do_not_rescan_previous_steps() {
    use ycoding_store::TableSpec;

    let store = support::store();
    let sessions = Service::new(store.client());
    let owner = id("ses_one");
    let asked = names(&["msg_ses_one_old", "msg_ses_one_new"]);
    store
        .submit(|tx| {
            for ordinal in 1..=128 {
                let mut row = Step::new("ses_one", ordinal, "old", 100).row();
                row.connection_identity_digest = Some("synthetic-a".into());
                RequestTable::insert(tx, &row)?;
            }
            Ok(())
        })
        .unwrap()
        .wait()
        .unwrap();
    let previous = sessions
        .provider_accounts(&owner, "synthetic-a", &asked)
        .unwrap();
    assert_eq!(previous, ["msg_ses_one_old".into()].into());
    let read = store.read_statement(32);
    let bounded = Service::new(read.client().clone());
    let mut new = Step::new("ses_one", 129, "new", 100).row();
    new.connection_identity_digest = Some("synthetic-a".into());
    let key = RequestTable::primary_key(&new);
    store
        .submit(move |tx| RequestTable::insert(tx, &new))
        .unwrap()
        .wait()
        .unwrap();
    let current = bounded.provider_accounts(&owner, "synthetic-a", &asked);
    assert_eq!(
        current.expect("one Step rescanned the owner's request history"),
        ["msg_ses_one_old".into(), "msg_ses_one_new".into()].into()
    );
    store
        .submit(move |tx| {
            let mut row = tx.get::<RequestTable>(&key)?.unwrap();
            row.connection_identity_digest = Some("synthetic-b".into());
            RequestTable::put(tx, &row)?;
            RequestTable::delete(
                tx,
                &RequestTable::primary_key(&Step::new("ses_one", 1, "old", 100).row()),
            )
        })
        .unwrap()
        .wait()
        .unwrap();
    assert_eq!(
        bounded
            .provider_accounts(&owner, "synthetic-a", &asked)
            .unwrap(),
        previous
    );
    assert_eq!(
        bounded
            .provider_accounts(&owner, "synthetic-b", &asked)
            .unwrap(),
        ["msg_ses_one_new".into()].into()
    );
    assert!(read.usage().work <= 32);
}

#[test]
fn provider_accounts_follow_requests_that_move_or_go() {
    use ycoding_store::TableSpec;

    let store = support::store();
    let service = Service::new(store.client());
    let mut row = Step::new("ses_one", 1, "a0", 100).row();
    row.connection_identity_digest = Some("synthetic-a".into());
    let key = RequestTable::primary_key(&row);
    store
        .submit(move |tx| RequestTable::insert(tx, &row))
        .unwrap()
        .wait()
        .unwrap();
    let asked = names(&["msg_ses_one_a0"]);
    let accounts =
        |owner: &str, digest: &str| service.provider_accounts(&id(owner), digest, &asked);
    let first = accounts("ses_one", "synthetic-a").unwrap();
    assert_eq!(first, ["msg_ses_one_a0".into()].into());
    assert!(accounts("ses_two", "synthetic-a").unwrap().is_empty());
    assert!(accounts("ses_one", "synthetic-b").unwrap().is_empty());
    let moved = key.clone();
    store
        .submit(move |tx| {
            let mut row = tx.get::<RequestTable>(&moved)?.unwrap();
            row.session_id = "ses_two".into();
            RequestTable::put(tx, &row)
        })
        .unwrap()
        .wait()
        .unwrap();
    assert!(accounts("ses_one", "synthetic-a").unwrap().is_empty());
    assert_eq!(accounts("ses_two", "synthetic-a").unwrap(), first);
    store
        .submit(move |tx| RequestTable::delete(tx, &key))
        .unwrap()
        .wait()
        .unwrap();
    assert!(accounts("ses_two", "synthetic-a").unwrap().is_empty());
}

#[test]
fn current_and_team_diagnostics_read_prepared_model_rows_not_request_history() {
    use ycoding_store::{
        TableSpec,
        resources::{Usage, UsageTable},
    };

    let store = support::store();
    timeline(&store, "ses_gen", &tested(), Some("msg_ses_gen_boundary"));
    let sessions = Service::new(store.client());
    let session = id("ses_gen");
    let activity = ycoding_core::generation_activity::Service::new(0, 0);
    let usage = |model: model::Ref, logical, cost| Usage {
        session_id: "ses_gen".into(),
        model_key: model.id.clone(),
        model: Document::from_domain(&model).unwrap(),
        logical,
        physical: logical,
        helpers: 0,
        continued: 0,
        fallback: 0,
        cost,
        input: logical,
        output: 0,
        reasoning: 0,
        cache_read: 0,
        cache_write: 0,
    };
    for (start, end) in [(4, 1024), (1025, 1025)] {
        store
            .submit(move |tx| {
                for ordinal in start..=end {
                    let mut step = Step::new("ses_gen", ordinal, "a3", 50);
                    step.model = other();
                    RequestTable::insert(tx, &step.row())?;
                }
                UsageTable::put(tx, &usage(tested(), 3, None))?;
                UsageTable::put(tx, &usage(other(), end - 3, Some(1.0)))
            })
            .unwrap()
            .wait()
            .unwrap();
        let read = store.read_statement(64);
        let bounded = Service::new(read.client().clone());
        let current = bounded
            .current_diagnostics(&session, &activity)
            .unwrap()
            .unwrap();
        let step = bounded.step_diagnostics(&session).unwrap().unwrap();
        assert_eq!(
            tokens(current.generation_speed.as_ref().unwrap()),
            [100, 200]
        );
        assert_eq!(
            tokens(step.info.generation_speed.as_ref().unwrap()),
            [100, 200, 400]
        );
        let requests = current.requests.as_ref().unwrap();
        assert_eq!(step.info.requests.as_ref(), Some(requests));
        assert_eq!(requests.logical.get(), end);
        let models = requests.models.as_ref().unwrap();
        assert_eq!(models.len(), 2);
        assert_eq!(models[0].model, other());
        assert_eq!(models[0].requests.get(), end - 3);
        assert_eq!(models[1].cost, None);
        let cold = read.usage();
        assert_eq!(cold.tables.get(RequestTable::NAME), None);
        assert_eq!(cold.tables.get(MessageTable::NAME), None);
        assert!((2..=4).contains(&cold.tables[UsageTable::NAME]));
        assert_eq!(
            bounded.current_diagnostics(&session, &activity).unwrap(),
            Some(current)
        );
        assert_eq!(
            bounded.step_diagnostics(&session).unwrap().unwrap().info,
            step.info
        );
        assert_eq!(read.usage(), cold);
    }
    drop(sessions);
}

#[test]
fn prepared_diagnostics_keep_sparse_samples_without_loading_source_history() {
    let store = support::store();
    timeline(&store, "ses_gen", &tested(), None);
    store
        .submit(|tx| {
            for ordinal in 4..=1030 {
                let mut step = Step::new("ses_gen", ordinal, "other", 5);
                match ordinal % 3 {
                    0 => step.model = other(),
                    1 => step.source = "title",
                    _ => step.timing = None,
                }
                RequestTable::insert(tx, &step.row())?;
            }
            Ok(())
        })
        .unwrap()
        .wait()
        .unwrap();
    let sessions = Service::new(store.client());
    assert_eq!(tokens(&speed(&sessions, "ses_gen", None)), [100, 200, 400]);
    let read = store.read_statement(48);
    let bounded = Service::new(read.client().clone());
    assert_eq!(
        tokens(&speed(&bounded, "ses_gen", Some("msg_ses_gen_boundary"))),
        [100, 200]
    );
    for name in ["session_provider_request", "session_message"] {
        assert_eq!(read.usage().tables.get(name), None, "decoded {name}");
    }
}

#[test]
fn prepared_samples_follow_timing_removal_and_message_replacement() {
    let store = support::store();
    let service = Service::new(store.client());
    timeline(&store, "ses_gen", &tested(), None);
    let activity = ycoding_core::generation_activity::Service::new(0, 0);
    let snapshot = || {
        service
            .snapshot(&id("ses_gen"), 100, None, &activity)
            .unwrap()
    };
    let before = snapshot();
    assert_eq!(tokens(&before.generation_speed.unwrap()), [100, 200, 400]);
    store
        .submit(|tx| {
            let mut row = Step::new("ses_gen", 3, "a3", 400).row();
            row.timing = None;
            RequestTable::put(tx, &row)?;
            tx.delete::<RequestTable>(&ycoding_store::tuple_key(&[
                ycoding_store::KeyPart::String(&"prq_ses_gen_1".into()),
            ]))?;
            Ok(())
        })
        .unwrap()
        .wait()
        .unwrap();
    let after = snapshot();
    assert_eq!(before.watermark, after.watermark);
    assert_eq!(tokens(&after.generation_speed.unwrap()), [200]);
    store.submit(|tx| {
        for name in ["a0", "a1", "a3"] {
            let key = ycoding_store::tuple_key(&[ycoding_store::KeyPart::String(&format!("msg_ses_gen_{name}").as_str().into())]);
            let mut row = tx.get::<MessageTable>(&key)?.unwrap();
            row.data = parse_json(r#"{"time":{"created":1},"agent":"build","model":{"providerID":"local","id":"test"},"content":[]}"#).unwrap();
            MessageTable::put(tx, &row)?;
        }
        Ok(())
    }).unwrap().wait().unwrap();
    assert!(
        service
            .current_diagnostics(&id("ses_gen"), &activity)
            .unwrap()
            .is_none()
    );
    assert!(snapshot().generation_speed.is_none());
}

#[test]
fn diagnostics_counts_only_requests_whose_assistant_precedes_the_boundary() {
    let store = support::store();
    let service = Service::new(store.client());
    timeline(&store, "ses_gen", &tested(), None);

    assert_eq!(tokens(&speed(&service, "ses_gen", None)), [100, 200, 400]);
    assert_eq!(
        tokens(&speed(&service, "ses_gen", Some("msg_ses_gen_boundary"))),
        [100, 200]
    );
    assert_eq!(
        tokens(&speed(&service, "ses_gen", Some("msg_ses_gen_a3"))),
        [100, 200]
    );
    assert_eq!(
        tokens(&speed(&service, "ses_gen", Some("msg_ses_gen_a1"))),
        [100]
    );
}

#[test]
fn bounded_speed_aggregates_only_the_bounded_samples() {
    let store = support::store();
    let service = Service::new(store.client());
    timeline(&store, "ses_gen", &tested(), None);

    let history = speed(&service, "ses_gen", Some("msg_ses_gen_boundary"));
    let latest = history.latest.unwrap();
    assert_eq!(
        (
            latest.tokens.get(),
            latest.duration_ns.get(),
            latest.tokens_per_second
        ),
        (300, 2 * SECOND_NS as i64, 150.0)
    );
}

#[test]
fn bounded_speed_follows_the_measured_model_and_unbounded_speed_follows_the_selected_model() {
    let store = support::store();
    let service = Service::new(store.client());
    session_row(&store, "ses_gen", &other(), None);
    message(&store, "ses_gen", "a0", "assistant", 0, "test");
    message(&store, "ses_gen", "boundary", "user", 1, "test");
    message(&store, "ses_gen", "a2", "assistant", 2, "other");
    let mut earlier = Step::new("ses_gen", 1, "a0", 7);
    earlier.model = other();
    earlier.insert(&store);
    Step::new("ses_gen", 2, "a0", 100).insert(&store);
    Step::new("ses_gen", 3, "a2", 25).insert(&store);
    let mut later = Step::new("ses_gen", 4, "a2", 50);
    later.model = other();
    later.insert(&store);

    let unbounded = speed(&service, "ses_gen", None);
    assert_eq!(unbounded.model, Some(other()));
    assert_eq!(tokens(&unbounded), [7, 50]);
    let bounded = speed(&service, "ses_gen", Some("msg_ses_gen_boundary"));
    assert_eq!(bounded.model, Some(tested()));
    assert_eq!(tokens(&bounded), [100]);
}

#[test]
fn bounded_speed_keeps_the_newest_eight_valid_samples_before_the_boundary() {
    let store = support::store();
    let service = Service::new(store.client());
    session_row(&store, "ses_gen", &tested(), None);
    let mut seq = 0;
    let mut ordinal = 0;
    for tokens in (1..=10).map(|index| index * 10) {
        let name = format!("a{seq}");
        message(&store, "ses_gen", &name, "assistant", seq, "test");
        ordinal += 1;
        Step::new("ses_gen", ordinal, &name, tokens).insert(&store);
        let mut invalid = [
            Step {
                timing: None,
                ..Step::new("ses_gen", 0, &name, 0)
            },
            Step {
                timing: Some(r#"{"totalMs":5,"firstOutputMs":1}"#.into()),
                ..Step::new("ses_gen", 0, &name, 0)
            },
            Step {
                timing: Some(r#"{"generatedTokens":9}"#.into()),
                ..Step::new("ses_gen", 0, &name, 0)
            },
            Step {
                source: "title",
                ..Step::new("ses_gen", 0, &name, 999)
            },
            Step {
                model: other(),
                ..Step::new("ses_gen", 0, &name, 888)
            },
        ];
        for step in &mut invalid {
            ordinal += 1;
            step.ordinal = ordinal;
        }
        invalid.into_iter().for_each(|step| step.insert(&store));
        seq += 1;
    }
    message(&store, "ses_gen", "boundary", "user", seq, "test");
    for (offset, tokens) in [7_000, 8_000].into_iter().enumerate() {
        let name = format!("later{offset}");
        message(
            &store,
            "ses_gen",
            &name,
            "assistant",
            seq + 1 + offset as i64,
            "test",
        );
        ordinal += 1;
        Step::new("ses_gen", ordinal, &name, tokens).insert(&store);
    }

    let history = speed(&service, "ses_gen", Some("msg_ses_gen_boundary"));
    assert_eq!(tokens(&history), [30, 40, 50, 60, 70, 80, 90, 100]);
    assert_eq!(history.latest.unwrap().tokens.get(), 520);
    assert_eq!(
        tokens(&speed(&service, "ses_gen", None)),
        [50, 60, 70, 80, 90, 100, 7_000, 8_000]
    );
}

#[test]
fn bounded_speed_without_valid_samples_reports_no_numeric_sample() {
    let store = support::store();
    let service = Service::new(store.client());
    session_row(&store, "ses_gen", &tested(), None);
    message(&store, "ses_gen", "a0", "assistant", 0, "test");
    message(&store, "ses_gen", "boundary", "user", 1, "test");
    message(&store, "ses_gen", "a2", "assistant", 2, "test");
    Step {
        timing: None,
        ..Step::new("ses_gen", 1, "a0", 0)
    }
    .insert(&store);
    Step {
        timing: Some(r#"{"totalMs":5}"#.into()),
        ..Step::new("ses_gen", 2, "a0", 0)
    }
    .insert(&store);
    Step::new("ses_gen", 3, "a2", 300).insert(&store);

    let history = speed(&service, "ses_gen", Some("msg_ses_gen_boundary"));
    assert_eq!(history.model, Some(tested()));
    assert!(history.recent.is_empty());
    assert!(history.latest.is_none());
    assert_eq!(tokens(&speed(&service, "ses_gen", None)), [300]);
}

#[test]
fn bounded_speed_follows_request_order_up_to_the_boundary_assistants_newest_request() {
    let store = support::store();
    let service = Service::new(store.client());
    session_row(&store, "ses_gen", &tested(), None);
    message(&store, "ses_gen", "a0", "assistant", 0, "test");
    message(&store, "ses_gen", "boundary", "user", 1, "test");
    message(&store, "ses_gen", "a2", "assistant", 2, "test");
    Step {
        assistant: None,
        ..Step::new("ses_gen", 1, "a0", 100)
    }
    .insert(&store);
    Step::new("ses_gen", 2, "a0", 200).insert(&store);
    Step::new("ses_gen", 3, "a2", 300).insert(&store);
    Step {
        assistant: None,
        ..Step::new("ses_gen", 4, "a2", 400)
    }
    .insert(&store);

    assert_eq!(
        tokens(&speed(&service, "ses_gen", Some("msg_ses_gen_boundary"))),
        [100, 200]
    );
    assert_eq!(
        tokens(&speed(&service, "ses_gen", None)),
        [100, 200, 300, 400]
    );
}

#[test]
fn bounded_speed_is_empty_when_the_boundary_assistant_has_no_linked_request() {
    let store = support::store();
    let service = Service::new(store.client());
    session_row(&store, "ses_gen", &tested(), None);
    message(&store, "ses_gen", "a0", "assistant", 0, "test");
    message(&store, "ses_gen", "boundary", "user", 1, "test");
    message(&store, "ses_gen", "a2", "assistant", 2, "test");
    Step {
        assistant: None,
        ..Step::new("ses_gen", 1, "a0", 100)
    }
    .insert(&store);
    Step::new("ses_gen", 2, "a2", 200).insert(&store);

    let history = speed(&service, "ses_gen", Some("msg_ses_gen_boundary"));
    assert_eq!(history.model, Some(tested()));
    assert!(history.recent.is_empty());
    assert!(history.latest.is_none());
    assert_eq!(tokens(&speed(&service, "ses_gen", None)), [100, 200]);
}

#[test]
fn snapshot_speed_stops_at_the_staged_revert_boundary() {
    let store = support::store();
    let service = Service::new(store.client());
    timeline(&store, "ses_live", &tested(), None);
    timeline(
        &store,
        "ses_revert",
        &tested(),
        Some("msg_ses_revert_boundary"),
    );

    let live = service
        .snapshot(
            &id("ses_live"),
            100,
            None,
            &ycoding_core::generation_activity::Service::new(0, 0),
        )
        .unwrap();
    assert_eq!(tokens(&live.generation_speed.unwrap()), [100, 200, 400]);

    let reverted = service
        .snapshot(
            &id("ses_revert"),
            100,
            None,
            &ycoding_core::generation_activity::Service::new(0, 0),
        )
        .unwrap();
    let history = reverted.generation_speed.unwrap();
    assert_eq!(tokens(&history), [100, 200]);
    assert_eq!(
        Some(history),
        service
            .diagnostics(
                &id("ses_revert"),
                Some(&message_id("msg_ses_revert_boundary")),
                &ycoding_core::generation_activity::Service::new(0, 0)
            )
            .unwrap()
            .unwrap()
            .generation_speed
    );
}

#[test]
fn snapshot_speed_is_absent_when_no_measured_assistant_precedes_the_revert() {
    let store = support::store();
    let service = Service::new(store.client());
    session_row(
        &store,
        "ses_revert",
        &tested(),
        Some("msg_ses_revert_boundary"),
    );
    message(&store, "ses_revert", "boundary", "user", 0, "test");
    message(&store, "ses_revert", "a1", "assistant", 1, "test");
    Step::new("ses_revert", 1, "a1", 100).insert(&store);

    assert!(
        service
            .snapshot(
                &id("ses_revert"),
                100,
                None,
                &ycoding_core::generation_activity::Service::new(0, 0)
            )
            .unwrap()
            .generation_speed
            .is_none()
    );
}

#[compio::test]
async fn request_reset_boundaries_follow_compaction_replacement_and_helper_order() {
    use ycoding_core::session::provider_request::Begin;
    use ycoding_store::TableSpec;
    let store = support::store();
    let session = id("ses_one");
    let first = Step::new("ses_one", 1, "initial", 10).row();
    let begin = Begin {
        session,
        model: first.model.domain().unwrap(),
        route_id: "test".into(),
        connection_identity_digest: None,
        prompt_cache_key: "cachekey-1".into(),
        system_digest: "system".into(),
        tool_digest: "tools".into(),
    };
    let service = Service::new(store.client());
    store
        .submit(move |tx| {
            RequestTable::insert(tx, &first)?;
            for n in 2..=260 {
                let mut helper = Step::new("ses_one", n, "helper", 10).row();
                helper.source = if n == 2 { "compaction" } else { "title" }.into();
                RequestTable::insert(tx, &helper)?;
            }
            Ok(())
        })
        .unwrap()
        .await
        .unwrap();
    let next = service.begin_provider_request(&begin).await.unwrap();
    assert_eq!(next.request, 261);
    assert_eq!(next.default_invalidation, "compaction-reset");
    store
        .submit(|tx| {
            let mut row = Step::new("ses_one", 2, "helper", 10).row();
            row.source = "goal".into();
            RequestTable::put(tx, &row)?;
            tx.delete::<RequestTable>(&RequestTable::primary_key(
                &Step::new("ses_one", 260, "helper", 10).row(),
            ))
        })
        .unwrap()
        .await
        .unwrap();
    let next = service.begin_provider_request(&begin).await.unwrap();
    assert_eq!(next.request, 262);
    assert_eq!(next.default_invalidation, "provider-not-reported");
}
