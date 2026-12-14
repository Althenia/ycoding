use ycoding_core::session::{context_manifest, index, skill_status, store::Service};
use ycoding_schema::{
    DomainDecode, JsonValue, instruction, parse_json, session,
    session_skill_status::{Info, State},
};
use ycoding_store::{
    Error, KeyPart, Metadata, Options, ReadUsage, Store, TableSpec, native, project,
    session::{
        Document, Manifest, ManifestTable, Message, MessageTable, Revision, RevisionTable,
        SessionTable, latest_sequence, reserve_sequence,
    },
    tuple_key,
};

#[path = "session_support/record.rs"]
mod support;

fn store() -> Store {
    let store = Store::disposable(
        Options::core(),
        native::catalog(native::DatabaseKind::Core),
        Metadata::new([61; 16], 1),
    )
    .unwrap();
    store
        .submit(|tx| {
            project::ProjectTable::insert(
                tx,
                &project::Project {
                    id: "prj_one".into(),
                    worktree: "/project".into(),
                    vcs: None,
                    name: None,
                    icon_url: None,
                    icon_url_override: None,
                    icon_color: None,
                    time_created: 1,
                    time_updated: 1,
                    time_initialized: None,
                    sandboxes: vec![],
                    commands: None,
                },
            )?;
            SessionTable::insert(tx, &support::record("ses_one"))
        })
        .unwrap()
        .wait()
        .unwrap();
    store
}

fn message(seq: i64, kind: &str, fields: &str) -> Message {
    Message {
        id: format!("msg_at_{seq}").into(),
        session_id: "ses_one".into(),
        type_: kind.into(),
        seq,
        time_created: seq,
        time_updated: seq,
        data: parse_json(&format!(r#"{{"time":{{"created":{seq}}},{fields}}}"#)).unwrap(),
    }
}

fn activation(seq: i64, skill: i64, body: &str) -> Message {
    message(
        seq,
        "skill",
        &format!(r#""skill":"skill-{skill}","name":"Skill {skill}","text":"{body}""#),
    )
}

fn reader(store: &Store) -> (Service, ycoding_store::ReadStatement) {
    let reads = store.read_statement(usize::MAX);
    (Service::new(reads.client().clone()), reads)
}

fn assert_prepared(usage: &ReadUsage, statuses: usize) {
    for table in [MessageTable::NAME, RevisionTable::NAME, ManifestTable::NAME] {
        assert_eq!(
            usage.tables.get(table),
            None,
            "query visited {table}: {usage:?}"
        );
    }
    assert!(
        usage.work <= statuses + 8,
        "query performed per-holder seeks: {usage:?}"
    );
}

#[compio::test]
async fn isolation_skills_cold_warm_evicted_and_revised_match_the_message_fold() {
    let store = store();
    let id = session::Id::new("ses_one").unwrap();
    let mut rows = (1..=137)
        .map(|seq| activation(seq, seq, "first"))
        .collect::<Vec<_>>();
    rows.push(message(138, "agent-switched", r#""agent":"build""#));
    rows.push(message(139, "skill", r#""skill":"skill-2","name":"Two","text":"second","conflicts":{"skills":["skill-4"],"instructions":["core/decision-input"]}"#));
    rows.push(message(140, "assistant", r#""agent":"build","model":{"providerID":"local","id":"test"},"content":[{"type":"tool","id":"call_first","name":"skill","time":{"created":140},"state":{"status":"completed","input":{"id":"skill-4"},"content":[],"structured":{"name":"Four","directory":"/skills","output":"tool output"}}},{"type":"tool","id":"call_duplicate","name":"skill","time":{"created":140},"state":{"status":"completed","input":{"id":"skill-4"},"content":[],"structured":{"name":"Four","directory":"/skills","output":"ignore","alreadyActive":true}}}]"#));
    let seed = rows.clone();
    store
        .submit(move |tx| {
            for n in 0..257 {
                let owner = format!("ses_bystander_{n}");
                SessionTable::insert(tx, &support::record(&owner))?;
                MessageTable::insert(
                    tx,
                    &Message {
                        session_id: owner.into(),
                        id: format!("msg_bystander_{n}").into(),
                        ..activation(1, 1, &format!("other {n}"))
                    },
                )?;
            }
            for row in &seed {
                MessageTable::insert(tx, row)?;
            }
            reserve_sequence(tx, &"ses_one".into(), 140)
        })
        .unwrap()
        .await
        .unwrap();
    let reference = |rows: &[Message], keys: &[instruction::Key]| {
        skill_status::list(
            &rows
                .iter()
                .map(|row| row.info().unwrap())
                .collect::<Vec<_>>(),
            keys,
        )
    };
    let owner = Service::new(store.client());
    let (cold, cold_reads) = reader(&store);
    let first = cold.skills_async(&id, &[]).await.unwrap();
    assert_eq!(first.len(), 137);
    assert_eq!(first, reference(&rows, &[]));
    assert_eq!(first[1].id.as_str(), Some("skill-2"));
    assert_eq!(first[3].content.as_str(), Some("tool output"));
    assert_eq!(first[1].conflicts.len(), 1);
    let keys =
        [instruction::Key::decode(&JsonValue::String("core/decision-input".into())).unwrap()];
    let (warm, warm_reads) = reader(&store);
    assert_eq!(
        warm.skills_async(&id, &keys).await.unwrap(),
        reference(&rows, &keys)
    );
    assert_eq!(warm.skills(&id, &[]).unwrap(), first);
    assert_eq!(warm_reads.usage(), ReadUsage::default());
    for n in 0..257 {
        let other = session::Id::new(format!("ses_bystander_{n}")).unwrap();
        let status = owner.skills(&other, &[]).unwrap();
        assert_eq!(status.len(), 1);
        assert_eq!(
            status[0].content.as_str(),
            Some(format!("other {n}").as_str())
        );
    }
    let (evicted, evicted_reads) = reader(&store);
    assert_eq!(evicted.skills(&id, &[]).unwrap(), first);
    let edit = message(
        139,
        "skill",
        r#""skill":"skill-2","name":"Two","text":"edited","skillDeactivations":[{"skill":"skill-2","reason":"conflict_resolved"}]"#,
    );
    rows[138] = edit.clone();
    store
        .submit(move |tx| MessageTable::put(tx, &edit))
        .unwrap()
        .await
        .unwrap();
    let (invalidated, changed_reads) = reader(&store);
    let changed = invalidated.skills_async(&id, &keys).await.unwrap();
    assert_eq!(changed, reference(&rows, &keys));
    assert_eq!(changed[1].content.as_str(), Some("edited"));
    assert_eq!(changed[1].state, inactive("conflict_resolved"));
    assert!(changed[3].conflicts.is_empty());
    let deleted = MessageTable::primary_key(&rows.remove(138));
    store
        .submit(move |tx| tx.delete::<MessageTable>(&deleted))
        .unwrap()
        .await
        .unwrap();
    let reverted = owner.skills(&id, &[]).unwrap();
    assert_eq!(reverted, reference(&rows, &[]));
    assert_eq!(reverted[1].state, inactive("agent_switched"));
    assert_eq!(
        latest_sequence(&store.snapshot().unwrap(), id.as_lossless()).unwrap(),
        140
    );
    let work = [
        cold_reads.usage(),
        evicted_reads.usage(),
        changed_reads.usage(),
    ];
    eprintln!("skills cold/evicted/revised winners=137 bystanders=257 {work:?}");
    for usage in work {
        assert_prepared(&usage, first.len());
    }
}

fn inactive(reason: &str) -> State {
    State::Inactive {
        inactive_reason: reason.into(),
    }
}

fn manifest(through: i64) -> Manifest {
    let content = parse_json(&format!(r#"{{"schemaVersion":1,"baseContextRevision":0,"coveredThrough":{{"messageID":"msg_at_9","seq":9}},"protectedState":[],"exclusions":[],"inputTokens":10,"retainedTokens":5,"summary":{{"text":"checkpoint","coveredThrough":{{"messageID":"msg_at_{through}","seq":{through}}},"digest":"{}"}}}}"#, "a".repeat(64))).unwrap();
    context_manifest::parse_manifest(&content).unwrap();
    Manifest {
        digest: context_manifest::payload_digest(&content).into(),
        schema_version: 1,
        content: Document::new(content).unwrap(),
        input_tokens: 10,
        retained_tokens: 5,
        time_created: 10,
    }
}

fn states(statuses: &[Info]) -> Vec<State> {
    statuses.iter().map(|s| s.state.clone()).collect()
}

#[compio::test]
async fn isolation_skills_overlapping_lineage_is_prepared_and_history_stays_indexed() {
    let store = store();
    let id = session::Id::new("ses_one").unwrap();
    let short = manifest(2);
    let long = manifest(6);
    let short_key = ManifestTable::primary_key(&short);
    let long_digest = long.digest.clone();
    store.submit(move |tx| {
        for seq in [2, 6, 9] {
            MessageTable::insert(tx, &activation(seq, seq, "active"))?;
        }
        ManifestTable::insert(tx, &short)?;
        ManifestTable::insert(tx, &long)?;
        for revision in 1..=130 {
            RevisionTable::insert(tx, &Revision {
                session_id: "ses_one".into(), revision,
                parent_revision: (revision > 1).then_some(revision - 1),
                manifest_digest: Some(if revision == 1 { long.digest.clone() } else { short.digest.clone() }),
                covered_through_message_id: Some("msg_at_9".into()), covered_through_seq: Some(9),
                activation_event_id: None, activation_sequence: None, time_created: revision + 10,
            })?;
            let job = message(revision + 10, "compaction", &format!(r#""jobID":"cmp_{revision}","trigger":"manual","status":"completed","revision":{revision},"boundary":{{"messageID":"msg_at_9","seq":9}},"metrics":{{"excludedMessages":1,"excludedParts":0,"inputTokens":10,"retainedTokens":5}}"#));
            job.info()?;
            MessageTable::insert(tx, &job)?;
        }
        Ok(())
    }).unwrap().await.unwrap();
    let owner = Service::new(store.client());
    let (cold, reads) = reader(&store);
    let compacted = inactive("compacted");
    let initial = cold.skills_async(&id, &[]).await.unwrap();
    assert_eq!(
        states(&initial),
        [compacted.clone(), compacted.clone(), State::Active]
    );
    let (history, history_reads) = reader(&store);
    let jobs = history.compaction_history(&id).unwrap();
    assert_eq!(jobs.data.len(), 100);
    assert!(jobs.truncated);
    assert_eq!(jobs.completed_count.get(), 130);
    assert_eq!(jobs.completed_before.get(), 30);
    assert_eq!(jobs.total_saved_tokens.get(), 650);
    assert!(jobs.data.iter().map(|job| job.created.get()).eq(41..=140));
    assert_eq!(history_reads.usage().rows, 101);
    let revision_key = tuple_key(&[KeyPart::String(id.as_lossless()), KeyPart::I64(1)]);
    let replace = revision_key.clone();
    store
        .submit(move |tx| {
            let mut revision = tx.get::<RevisionTable>(&replace)?.unwrap();
            revision.manifest_digest = Some(manifest(2).digest);
            RevisionTable::put(tx, &revision)
        })
        .unwrap()
        .await
        .unwrap();
    let (revised, revised_reads) = reader(&store);
    let shorter = revised.skills_async(&id, &[]).await.unwrap();
    assert_eq!(
        states(&shorter),
        [compacted.clone(), State::Active, State::Active]
    );
    let blob = store
        .submit(move |tx| {
            let blob = tx.get::<ManifestTable>(&short_key)?.unwrap();
            tx.delete::<ManifestTable>(&short_key)?;
            Ok(blob)
        })
        .unwrap()
        .await
        .unwrap();
    assert_eq!(states(&owner.skills(&id, &[]).unwrap()), vec![compacted; 3]);
    store
        .submit(move |tx| ManifestTable::insert(tx, &blob))
        .unwrap()
        .await
        .unwrap();
    assert_eq!(owner.skills_async(&id, &[]).await.unwrap(), shorter);
    store
        .submit(move |tx| {
            let mut revision = tx.get::<RevisionTable>(&revision_key)?.unwrap();
            revision.manifest_digest = Some(long_digest);
            RevisionTable::put(tx, &revision)
        })
        .unwrap()
        .await
        .unwrap();
    assert_eq!(owner.skills_async(&id, &[]).await.unwrap(), initial);
    eprintln!(
        "overlaps=130 cold={:?} revised={:?}",
        reads.usage(),
        revised_reads.usage()
    );
    assert_prepared(&reads.usage(), 3);
    assert_prepared(&revised_reads.usage(), 3);
}

#[compio::test]
async fn isolation_skills_one_edit_does_not_reprepare_the_owner() {
    use ycoding_store::session::diagnostics::SkillTable;
    let store = store();
    let id = session::Id::new("ses_one").unwrap();
    store
        .submit(|tx| {
            for seq in 1..=137 {
                MessageTable::insert(tx, &activation(seq, seq, "before"))?;
            }
            Ok(())
        })
        .unwrap()
        .await
        .unwrap();
    let preparation = store.read_statement(usize::MAX);
    let owner = Service::new(preparation.client().clone());
    let baseline = owner.skills_async(&id, &[]).await.unwrap();
    assert_eq!(baseline.len(), 137);
    let before = preparation.usage();
    store
        .submit(|tx| MessageTable::put(tx, &activation(69, 69, "after")))
        .unwrap()
        .await
        .unwrap();
    let (reader, reads) = reader(&store);
    let revised = reader.skills_async(&id, &[]).await.unwrap();
    let after = preparation.usage();
    assert_eq!(revised.len(), 137);
    assert_eq!(&revised[..68], &baseline[..68]);
    assert_eq!(revised[68].content.as_str(), Some("after"));
    assert_eq!(&revised[69..], &baseline[69..]);
    let changed_rows = [
        SkillTable::NAME,
        MessageTable::NAME,
        RevisionTable::NAME,
        ManifestTable::NAME,
    ]
    .into_iter()
    .map(|table| {
        after.tables.get(table).copied().unwrap_or_default()
            - before.tables.get(table).copied().unwrap_or_default()
    })
    .sum::<usize>();
    eprintln!(
        "skills edit winners=137 preparation_rows={changed_rows} query={:?}",
        reads.usage()
    );
    assert!(
        changed_rows <= 16,
        "one changed activation reread {changed_rows} source rows"
    );
    assert_prepared(&reads.usage(), revised.len());
}

#[compio::test]
async fn isolation_skills_snapshot_pressure_never_restores_a_stale_owner() {
    let store = store();
    let id = session::Id::new("ses_one").unwrap();
    store
        .submit(|tx| MessageTable::insert(tx, &activation(1, 1, "before")))
        .unwrap()
        .await
        .unwrap();
    let owner = Service::new(store.client());
    let before = owner.skills_async(&id, &[]).await.unwrap();
    assert_eq!(before[0].content.as_str(), Some("before"));
    ycoding_core::session::read_pipeline::ReadPipeline::for_client(&store.client())
        .sync()
        .await
        .unwrap();
    let pins = std::iter::from_fn(|| store.snapshot().ok()).collect::<Vec<_>>();
    assert!(!pins.is_empty());
    assert!(matches!(store.snapshot(), Err(Error::SnapshotLimit)));
    assert_eq!(owner.skills(&id, &[]).unwrap(), before);
    store
        .submit(|tx| MessageTable::put(tx, &activation(1, 1, "after")))
        .unwrap()
        .await
        .unwrap();
    let under_pressure = owner.skills_async(&id, &[]).await;
    drop(pins);
    match under_pressure {
        Ok(current) => assert_eq!(current[0].content.as_str(), Some("after")),
        Err(Error::QueueFull | Error::SnapshotLimit) => (),
        Err(error) => assert!(index::is_recovering(&error), "{error}"),
    }
    let (recovered, reads) = reader(&store);
    let current = recovered.skills_async(&id, &[]).await.unwrap();
    assert_eq!(current.len(), 1);
    assert_eq!(current[0].content.as_str(), Some("after"));
    assert_eq!(owner.skills(&id, &[]).unwrap(), current);
    assert_prepared(&reads.usage(), 1);
}

#[test]
fn isolation_skills_published_edit_fences_a_delayed_cache_observer() {
    use std::{
        sync::{Mutex, mpsc},
        time::Duration,
    };
    let store = store();
    let id = session::Id::new("ses_one").unwrap();
    store
        .submit(|tx| MessageTable::insert(tx, &activation(1, 1, "old")))
        .unwrap()
        .wait()
        .unwrap();
    let (send, entered) = mpsc::channel();
    let (release, receive) = mpsc::channel();
    let receive = Mutex::new(receive);
    let _gate = store.observe_projections(move |tables, _, _, _| {
        if tables.contains(&MessageTable::NAME) {
            send.send(()).unwrap();
            receive
                .lock()
                .unwrap()
                .recv_timeout(Duration::from_secs(5))
                .unwrap();
            return false;
        }
        true
    });
    let service = Service::new(store.client());
    assert_eq!(
        service.skills(&id, &[]).unwrap()[0].content.as_str(),
        Some("old")
    );
    let write = store
        .submit(|tx| MessageTable::put(tx, &activation(1, 1, "new")))
        .unwrap();
    entered.recv_timeout(Duration::from_secs(5)).unwrap();
    let during = service.skills(&id, &[]);
    release.send(()).unwrap();
    write.wait().unwrap();
    let current = service.skills(&id, &[]).unwrap();
    assert_eq!(current[0].content.as_str(), Some("new"));
    match during {
        Ok(result) => assert_eq!(result, current),
        Err(error) => assert!(index::is_recovering(&error)),
    }
}

#[compio::test]
#[ignore = "isolated release projection measurements"]
async fn projection_phase_costs() {
    use std::time::Instant;
    use ycoding_core::model_incident::{ReportInput, Service as Reports};
    use ycoding_store::model_incident::{Incident, IncidentTable};
    let store = store();
    let id = session::Id::new("ses_one").unwrap();
    let incident = |n: i64| Incident {
        id: format!("inc_cost_{n}").into(),
        time_created: n,
        kind: "fallback".into(),
        provider_id: "local".into(),
        model_id: format!("model-{n}").into(),
        agent: "build".into(),
        project_id: "prj_one".into(),
        session_id: "ses_one".into(),
        rule_ids: Document::new(JsonValue::Array(vec![])).unwrap(),
        category: "ordinary".into(),
        variant: None,
        profile: None,
        request_id: None,
        target: Some(
            Document::new(parse_json(r#"{"id":"mini","providerID":"local"}"#).unwrap()).unwrap(),
        ),
        decided_by: None,
    };
    store
        .submit(move |tx| {
            for n in 1..=257 {
                IncidentTable::insert(tx, &incident(n))?;
                if n <= 137 {
                    MessageTable::insert(tx, &activation(n, n, "original"))?;
                }
            }
            Ok(())
        })
        .unwrap()
        .await
        .unwrap();
    let input = ReportInput {
        group: ycoding_schema::model_incident::Group("agent".into()),
        from: Some(10),
        to: Some(1000),
        offset: Some(200),
        limit: Some(10),
    };
    let mut samples = std::collections::BTreeMap::<&str, Vec<u128>>::new();
    let mut measure = |name: &'static str, start: Instant| {
        samples
            .entry(name)
            .or_default()
            .push(start.elapsed().as_nanos())
    };
    let owner = Service::new(store.client());
    let reports = Reports::new(store.client());
    for i in 0..=100 {
        let start = Instant::now();
        let skills = owner.skills_async(&id, &[]).await.unwrap();
        measure(if i == 0 { "skills_cold" } else { "skills_warm" }, start);
        assert_eq!(skills.len(), 137);
        let start = Instant::now();
        let report = reports.report(input.clone()).await.unwrap();
        measure(
            if i == 0 {
                "incident_cold"
            } else {
                "incident_warm"
            },
            start,
        );
        assert_eq!(report.groups.get(), 248);
    }
    for i in 0..25 {
        let text = format!("changed-{i}");
        let edited = activation(65, 65, &text);
        let mut changed = incident(33);
        changed.time_created = 300 + i;
        let start = Instant::now();
        store
            .submit(move |tx| {
                MessageTable::put(tx, &edited)?;
                IncidentTable::put(tx, &changed)
            })
            .unwrap()
            .await
            .unwrap();
        measure("command", start);
        let start = Instant::now();
        let skills = owner.skills_async(&id, &[]).await.unwrap();
        measure("skills_invalidated", start);
        assert_eq!(skills[64].content.as_str(), Some(text.as_str()));
        let start = Instant::now();
        let report = reports
            .report(ReportInput {
                offset: None,
                ..input.clone()
            })
            .await
            .unwrap();
        measure("incident_invalidated", start);
        assert_eq!(report.rows[0].last.get(), 300 + i);
    }
    for i in 0..5 {
        ycoding_core::session::read_pipeline::ReadPipeline::for_client(&store.client())
            .sync()
            .await
            .unwrap();
        let pins = std::iter::from_fn(|| store.snapshot().ok()).collect::<Vec<_>>();
        assert!(!pins.is_empty());
        let text = format!("recovery-{i}");
        let edit = activation(65, 65, &text);
        store
            .submit(move |tx| MessageTable::put(tx, &edit))
            .unwrap()
            .await
            .unwrap();
        let start = Instant::now();
        let err = owner
            .skills_async(&id, &[])
            .await
            .expect_err("snapshot pressure must reject a cold fill");
        measure("skills_overload", start);
        assert!(
            matches!(err, Error::SnapshotLimit | Error::QueueFull) || index::is_recovering(&err)
        );
        drop(pins);
        let start = Instant::now();
        let skills = owner.skills_async(&id, &[]).await.unwrap();
        measure("skills_recovering", start);
        assert_eq!(skills[64].content.as_str(), Some(text.as_str()));
    }
    for (name, mut values) in samples {
        values.sort_unstable();
        let n = values.len();
        let quantile = |p: usize| values[(n * p).div_ceil(100) - 1];
        eprintln!(
            "projection_phase={name} n={n} p50_ns={} p95_ns={} p99_ns={} max_ns={}",
            quantile(50),
            quantile(95),
            quantile(99),
            quantile(100)
        );
    }
}
