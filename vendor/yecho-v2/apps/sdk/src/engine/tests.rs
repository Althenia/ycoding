use super::*;
use serde_json::json;

#[test]
fn delayed_stop_cannot_collect_the_next_generation() {
    let engine = Engine::new();
    let (first, _) = start(&engine, false);
    let workers = lock(&engine.workers);
    thread::scope(|scope| {
        let leaving = scope.spawn(|| engine.leave(first));
        let deadline = Instant::now() + Duration::from_secs(3);
        while engine.snapshot().state != State::Left {
            if Instant::now() >= deadline {
                drop(workers);
                panic!("call failed to finish before cleanup");
            }
            thread::yield_now();
        }
        let next = engine.prepare(Target::Rehearsal, Grant::private()).unwrap();
        drop(workers);
        assert_eq!(leaving.join().unwrap(), Err(STALE));
        engine.join(next).unwrap();
        assert_eq!(engine.snapshot().state, State::Ready);
        engine.leave(next).unwrap();
    });
}

fn segment(id: u64, text: &str, finalised: bool) -> Segment {
    Segment {
        id,
        speaker: Some("speaker-one".into()),
        text: text.into(),
        finalised,
        at_ms: id,
    }
}
fn start(engine: &Engine, retain: bool) -> (u64, String) {
    engine.select(Profile::system()).unwrap();
    let generation = engine
        .prepare(
            Target::Rehearsal,
            Grant {
                retain,
                ..Grant::private()
            },
        )
        .unwrap();
    engine.join(generation).unwrap();
    (generation, engine.snapshot().call_id.unwrap())
}
struct Recorder {
    log: Mutex<Vec<String>>,
    refuse: bool,
}
impl Credentials for Recorder {
    fn resolve(&self, _: &str, _: &str) -> Result<Secret> {
        Err(NO_HOST)
    }
}
impl Host for Recorder {
    fn begin_call(&self, _: &str, _: &str, _: u64) -> Result<()> {
        lock(&self.log).push("begin".into());
        Ok(())
    }
    fn append(&self, _: &str, segment: &Segment) -> Result<()> {
        lock(&self.log).push(format!("append {}", segment.id));
        if self.refuse {
            return Err(Error::new("storage", "No space."));
        }
        Ok(())
    }
    fn finish(&self, _: &str, _: u64, outcome: &Outcome) -> Result<()> {
        lock(&self.log).push(format!(
            "finish {} {} {}",
            outcome.ending.name(),
            outcome.reason,
            outcome.complete
        ));
        Ok(())
    }
}
fn recorded(refuse: bool) -> (Arc<Recorder>, Engine) {
    let host = Arc::new(Recorder {
        log: Mutex::default(),
        refuse,
    });
    (host.clone(), Engine::with_host(host))
}
fn accept(engine: &Engine, id: u64) -> Result<()> {
    let mut d = lock(&engine.shared.inner);
    let session = d.active.clone().unwrap();
    d.unsettled += 1;
    pipeline::settle(
        &engine.shared,
        &session,
        d,
        &segment(id, "spoken", true),
        Instant::now(),
    )
}
fn replay(engine: &Engine, after: u64) -> String {
    json!(engine.events(after, 128)).to_string()
}

#[test]
fn forgetting_a_call_purges_its_replay_and_leaves_the_next_call_intact() {
    let engine = Engine::new();
    let (first, old) = start(&engine, false);
    {
        let mut d = lock(&engine.shared.inner);
        d.emit(EventKind::Consent {
            speaker: "speaker-one".into(),
            granted: true,
        });
        d.transcript(segment(1, "first partial", false)).unwrap();
        d.transcript(segment(1, "first final", true)).unwrap();
        d.draft("first reply".into(), true);
    }
    engine.leave(first).unwrap();
    assert!(replay(&engine, 0).contains("first final"));
    assert_eq!(engine.snapshot().segments.len(), 1);

    let (second, current) = start(&engine, false);
    lock(&engine.shared.inner)
        .transcript(segment(1, "second final", true))
        .unwrap();
    let before = engine.snapshot().sequence;
    engine.forget(&old).unwrap();
    let left = replay(&engine, 0);
    for gone in ["first partial", "first final", "first reply", "granted"] {
        assert!(!left.contains(gone), "{gone}");
    }
    assert!(left.contains("second final"));
    let batch = engine.events(0, 128);
    assert!(
        batch
            .items
            .windows(2)
            .all(|pair| pair[0].sequence < pair[1].sequence)
    );
    assert_eq!(
        batch
            .items
            .iter()
            .filter(|event| matches!(event.kind, EventKind::Complete { .. })
                && event.call_id.as_deref() == Some(old.as_str()))
            .count(),
        1
    );
    let news = json!(engine.events(before, 128).items);
    assert_eq!(news[0]["kind"], json!({"type":"forgotten","call_id":old}));
    let view = engine.snapshot();
    assert_eq!(view.state, State::Ready);
    assert_eq!(view.generation, second);
    assert_eq!(view.call_id.as_deref(), Some(current.as_str()));
    assert_eq!(view.segments[0].text, "second final");
    assert_eq!(engine.forget(&current).unwrap_err().code, "busy");
    engine.listen(second, false).unwrap();
    engine.leave(second).unwrap();

    engine.forget(&current).unwrap();
    engine.forget(&current).unwrap();
    assert!(!replay(&engine, 0).contains("second final"));
    let view = engine.snapshot();
    assert_eq!(view.state, State::Idle);
    assert_eq!(view.generation, second);
    assert!(view.call_id.is_none() && view.segments.is_empty() && view.outcome.is_none());
    engine.acknowledge(view.sequence).unwrap();
    assert!(engine.events(0, 128).items.is_empty());
}

#[test]
fn forgetting_undelivered_finals_releases_backpressure_for_that_call_only() {
    let engine = Engine::new();
    let (first, old) = start(&engine, false);
    {
        let mut d = lock(&engine.shared.inner);
        for id in 0..512 {
            d.transcript(segment(id, "kept until read", true)).unwrap();
        }
        assert_eq!(
            d.transcript(segment(512, "full", true)).unwrap_err().code,
            "backpressure"
        );
    }
    engine.leave(first).unwrap();
    engine.select(Profile::system()).unwrap();
    let blocked = engine.prepare(Target::Rehearsal, Grant::private());
    assert_eq!(blocked.unwrap_err().code, "backpressure");
    engine.forget("another-call").unwrap();
    assert!(replay(&engine, 0).contains("kept until read"));
    engine.forget(&old).unwrap();
    assert!(!replay(&engine, 0).contains("kept until read"));
    let (second, _) = start(&engine, false);
    engine.leave(second).unwrap();
}

#[test]
fn accepted_finals_are_written_once_before_the_call_is_finished() {
    let (host, engine) = recorded(false);
    let (generation, _) = start(&engine, true);
    accept(&engine, 1).unwrap();
    accept(&engine, 2).unwrap();
    engine.leave(generation).unwrap();
    engine.leave(generation).unwrap();
    assert_eq!(
        *lock(&host.log),
        [
            "begin",
            "append 1",
            "append 2",
            "finish completed left true"
        ]
    );
    assert!(engine.snapshot().persisted);
    assert_eq!(engine.snapshot().segments.len(), 2);
}

#[test]
fn a_refused_final_ends_the_call_as_unsaved_without_another_write() {
    let (host, engine) = recorded(true);
    start(&engine, true);
    assert_eq!(accept(&engine, 1).unwrap_err().code, "storage");
    let deadline = Instant::now() + Duration::from_secs(5);
    while engine.snapshot().outcome.is_none() {
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(5));
    }
    let view = engine.snapshot();
    assert_eq!(view.state, State::Failed);
    assert_eq!(
        view.outcome,
        Some(Outcome {
            ending: Ending::Unsaved,
            reason: "storage",
            complete: false
        })
    );
    assert!(!view.persisted);
    assert_eq!(
        *lock(&host.log),
        ["begin", "append 1", "finish unsaved storage false"]
    );
    assert_eq!(
        engine
            .events(0, 128)
            .items
            .iter()
            .filter(|event| matches!(
                event.kind,
                EventKind::Complete {
                    persisted: false,
                    ..
                }
            ))
            .count(),
        1
    );
}

#[test]
fn words_are_written_only_while_their_speaker_allows_saving() {
    let (host, engine) = recorded(false);
    let session = Session {
        id: "call".into(),
        generation: 1,
        target: Target::Discord {
            guild_id: "1".into(),
            channel_id: "2".into(),
        },
        profile: Profile::system(),
        options: Options::default(),
        stop: Cancellation::default(),
        claimed: AtomicBool::new(false),
        speakers: Arc::default(),
        grant: Grant {
            retain: true,
            ..Grant::private()
        },
    };
    for (id, saving) in [(1, true), (2, false)] {
        let mut d = lock(&engine.shared.inner);
        d.saving("speaker-one".into(), saving);
        d.unsettled += 1;
        pipeline::settle(
            &engine.shared,
            &session,
            d,
            &segment(id, "spoken", true),
            Instant::now(),
        )
        .unwrap();
    }
    assert_eq!(*lock(&host.log), ["append 1"]);
    assert_eq!(lock(&engine.shared.inner).unsettled, 0);
    lock(&session.speakers).settle(Some([("speaker-one".into(), 9)].into()));
    let evidence = lock(&session.speakers).consents("google", "work");
    assert_eq!(evidence.len(), 1);
    assert_eq!(evidence[0].expires_at_ms, None);
}
