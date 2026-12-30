use super::{bounded, provider_selection_support as support};
use futures_channel::oneshot;
use futures_util::{
    FutureExt,
    future::{Either, select},
};
use serde_json::{Value, json};
use std::{sync::Arc, time::Duration};
use ycoding_core::{
    exec,
    meeting::{
        BoxFuture,
        ask::Questions,
        config::MeetingConfig,
        intelligence::Generate,
        runtime::{HEARTBEAT_TIMEOUT, MeetingRuntime, RuntimeOptions},
        store::{Change, MeetingDatabase, now, to_store},
    },
    resources::{catalog::Catalog, model},
    session::{
        analysis::{Analysis, Generator},
        run_coordinator::Coordinator,
        runner::Local,
        store::Service,
    },
};
use ycoding_schema::{project, session};
use ycoding_store::meeting as records;

struct Held<'a> {
    ask: BoxFuture<'a, Value>,
    answer: oneshot::Sender<String>,
}

impl Held<'_> {
    async fn release(self, answer: &str) -> Value {
        self.answer.send(answer.into()).unwrap();
        self.ask.await
    }

    async fn release_after_deletion(self) {
        let stale = self.release("Retired late answer").await;
        assert_ne!(stale["status"], "answered");
        assert!(stale.get("answer").is_none());
        assert!(!stale.to_string().contains("Retired"));
    }
}

struct Fixture {
    runtime: Arc<MeetingRuntime>,
    questions: Arc<Questions>,
    requests: async_channel::Receiver<(String, oneshot::Sender<String>)>,
    execution: Coordinator,
    store: ycoding_store::Store,
    _root: support::Root,
}

impl Fixture {
    async fn new() -> Self {
        let root = support::Root::new("ask-lifecycle");
        let store = support::store();
        let services = support::services(
            &store,
            Arc::new(model::Resolver::new(Catalog::new(Vec::new()))),
            "/project",
            &root,
            Arc::new(ycoding_ai::route::Executor::new(
                ycoding_ai::route::Executor::http_client().unwrap(),
            )),
            Arc::new(support::ClockControl::default()),
        );
        let location = services.location.clone();
        let execution = Coordinator::new(Arc::new(Local::new(services)));
        let analysis = Analysis::new(32_000);
        let generator = Arc::new(Generator::new(
            Service::new(store.client()),
            execution.clone(),
            analysis.clone(),
            location,
            project::Id::new("prj_one").unwrap(),
            None,
        ));
        let runtime = MeetingRuntime::new(RuntimeOptions {
            directory: root.path().to_owned(),
            database: MeetingDatabase::open(&root.path().join("meetings.redb")).unwrap(),
            config: MeetingConfig::defaults().unwrap(),
            create_session: Arc::new(move |parent, _| {
                let generator = generator.clone();
                Box::pin(async move { generator.create_session(parent.as_deref()).await })
            }),
            provider_factory: None,
            heartbeat_timeout: HEARTBEAT_TIMEOUT,
            generate: None,
            mcp: None,
        })
        .await
        .unwrap();
        let (send, requests) = async_channel::bounded(1);
        let generate: Generate = Arc::new(move |id, prompt| {
            assert!(analysis.contains(&session::Id::new(id).unwrap()));
            let (answer, receive) = oneshot::channel();
            send.try_send((prompt, answer)).unwrap();
            Box::pin(async move { receive.await.map_err(|_| "generation cancelled".into()) })
        });
        let questions = Questions::new(runtime.clone(), generate);
        Self {
            runtime,
            questions,
            requests,
            execution,
            store,
            _root: root,
        }
    }

    async fn select(&self, id: &str) {
        let state = self
            .runtime
            .control(json!({"action":"select","meetingID":id}))
            .await
            .unwrap();
        assert_eq!(state["meeting"]["id"], id);
    }

    async fn import(&self, id: &str, text: &str) {
        let session = self
            .runtime
            .create_session(None, self.runtime.config().analysis.model)
            .await
            .unwrap();
        let meeting = to_store(&json!({
            "id":id, "title":"Design review", "sessionID":session,
            "engineeringSessionID":"ses_one", "importKey":format!("recording-{id}")
        }))
        .unwrap();
        let db = self.runtime.database();
        db.write(move |tx| records::create_meeting(tx, &meeting, &now()))
            .await
            .unwrap();
        db.put_segment(&json!({
            "id":format!("{id}-speech"), "meetingID":id, "sequence":1, "source":"remote",
            "speakerID":"unknown", "startMs":0, "endMs":900, "rawText":text, "text":text,
            "state":"final", "model":"replay", "createdAt":"2026-10-12T00:00:00.000Z"
        }))
        .await
        .unwrap();
        db.update_meeting(id, Some("stopped"), Change::Keep, Change::Keep)
            .await
            .unwrap();
        self.select(id).await;
    }

    async fn hold(&self, question: &str, evidence: &str) -> Held<'_> {
        let ask: BoxFuture<'_, Value> = Box::pin(self.questions.ask(question.into()));
        let Either::Right((Ok((prompt, answer)), ask)) =
            select(ask, Box::pin(self.requests.recv())).await
        else {
            panic!("Ask must reach generation before completing");
        };
        let input: Value = serde_json::from_str(prompt.lines().last().unwrap()).unwrap();
        assert_eq!(input["question"], question);
        let transcript = input["transcript"].as_array().unwrap();
        assert_eq!(transcript.len(), 1);
        assert_eq!(transcript[0]["text"], evidence);
        let state = self.questions.state().unwrap();
        assert_eq!(state["ask"]["busy"], true);
        let pending = state["ask"]["history"].as_array().unwrap().last().unwrap();
        assert_eq!(pending["question"], question);
        assert_eq!(pending["status"], "pending");
        assert!(pending.get("answer").is_none());
        assert!(self.questions.settled().now_or_never().is_none());
        Held { ask, answer }
    }

    async fn settle(&self) {
        exec::timeout(Duration::from_secs(1), self.questions.settled())
            .await
            .expect("settled must not wait for abandoned generation");
        assert_eq!(self.questions.state().unwrap()["ask"]["busy"], false);
    }

    async fn erase(&self, id: &str) {
        self.runtime
            .control(json!({"action":"delete","meetingID":id,"confirmed":true}))
            .await
            .unwrap();
        let db = self.runtime.database();
        assert!(db.get_meeting(id).unwrap().is_none());
        assert!(db.segments(id, -1, 10).unwrap().is_empty());
    }

    async fn close(self) {
        self.settle().await;
        assert!(self.requests.is_empty());
        self.runtime.close().await.unwrap();
        self.execution.shutdown().await.unwrap();
        self.store.shutdown().unwrap();
    }
}

#[compio::test]
async fn dropping_a_held_ask_settles_without_publishing_an_answer_and_allows_another() {
    bounded(async {
        let fixture = Fixture::new().await;
        fixture.import("meet_plan", "Ship on Tuesday").await;
        let prior = fixture
            .hold("What day?", "Ship on Tuesday")
            .await
            .release("Tuesday")
            .await;
        assert_eq!(prior["answer"], "Tuesday");
        let Held { ask, answer } = fixture.hold("Which time?", "Ship on Tuesday").await;
        drop(ask);
        fixture.settle().await;
        assert!(answer.send("Never publish this".into()).is_err());
        let state = fixture.questions.state().unwrap();
        let history = state["ask"]["history"].as_array().unwrap();
        assert_eq!(history[0], prior);
        assert!(
            history
                .iter()
                .skip(1)
                .all(|entry| entry["status"] != "pending"
                    && entry["status"] != "answered"
                    && entry.get("answer").is_none())
        );
        let next = fixture
            .hold("What ships?", "Ship on Tuesday")
            .await
            .release("Not specified")
            .await;
        assert_eq!(next["status"], "answered");
        assert_eq!(next["answer"], "Not specified");
        let state = fixture.questions.state().unwrap();
        assert_eq!(
            state["ask"]["history"].as_array().unwrap().last().unwrap(),
            &next
        );
        assert!(!state.to_string().contains("Never publish this"));
        fixture.close().await;
    })
    .await;
}

#[compio::test]
async fn deleting_during_ask_fences_late_answers_even_after_reimport_of_the_same_id() {
    bounded(async {
        let fixture = Fixture::new().await;
        fixture.import("meet_other", "Keep this review").await;
        let other = fixture
            .hold("Other question?", "Keep this review")
            .await
            .release("Other answer")
            .await;
        assert_eq!(other["answer"], "Other answer");
        fixture.import("meet_plan", "Retired transcript").await;
        let old = fixture
            .hold("Retired question?", "Retired transcript")
            .await
            .release("Retired answer")
            .await;
        assert_eq!(old["status"], "answered");
        let late = fixture.hold("Retired pending?", "Retired transcript").await;
        let before = fixture.questions.state().unwrap();
        assert_eq!(before["ask"]["history"][0], old);
        assert!(
            fixture
                .runtime
                .control(json!({"action":"delete","meetingID":"meet_plan"}))
                .await
                .is_err()
        );
        assert_eq!(fixture.questions.state().unwrap()["ask"], before["ask"]);
        fixture.erase("meet_plan").await;
        let deleted = fixture.questions.state().unwrap();
        assert!(deleted.get("meeting").is_none());
        assert_eq!(deleted["ask"], json!({"history":[],"busy":false}));
        fixture.import("meet_plan", "Replacement transcript").await;
        let fresh = fixture.questions.state().unwrap();
        assert_eq!(fresh["ask"], json!({"history":[],"busy":false}));
        assert_eq!(fresh["segments"][0]["text"], "Replacement transcript");
        assert!(!fresh.to_string().contains("Retired"));
        let replacement = fixture
            .hold("Fresh question?", "Replacement transcript")
            .await;
        let pending = fixture.questions.state().unwrap();
        late.release_after_deletion().await;
        assert_eq!(fixture.questions.state().unwrap()["ask"], pending["ask"]);
        assert!(fixture.questions.settled().now_or_never().is_none());
        let answer = replacement.release("Fresh answer").await;
        assert_eq!(answer["answer"], "Fresh answer");
        fixture.settle().await;
        fixture.select("meet_other").await;
        let sibling = fixture.questions.state().unwrap();
        assert_eq!(sibling["ask"], json!({"history":[other],"busy":false}));
        assert_eq!(sibling["segments"][0]["text"], "Keep this review");
        fixture.select("meet_plan").await;
        let final_state = fixture.questions.state().unwrap();
        assert_eq!(final_state["ask"], json!({"history":[answer],"busy":false}));
        assert!(!final_state.to_string().contains("Retired"));
        fixture.close().await;
    })
    .await;
}

#[compio::test]
async fn deletion_followed_by_a_late_reply_preserves_another_meetings_pending_ask() {
    bounded(async {
        let fixture = Fixture::new().await;
        fixture.import("meet_plan", "Retired transcript").await;
        let late = fixture
            .hold("Retired question?", "Retired transcript")
            .await;
        fixture.import("meet_other", "Keep this review").await;
        let other = fixture.hold("Still working?", "Keep this review").await;
        let pending = fixture.questions.state().unwrap();
        fixture.erase("meet_plan").await;
        assert_eq!(fixture.questions.state().unwrap()["ask"], pending["ask"]);
        late.release_after_deletion().await;
        let state = fixture.questions.state().unwrap();
        assert_eq!(state["meeting"]["id"], "meet_other");
        assert_eq!(state["ask"], pending["ask"]);
        assert!(fixture.questions.settled().now_or_never().is_none());
        let reply = other.release("Still working").await;
        assert_eq!(reply["answer"], "Still working");
        fixture.settle().await;
        fixture.import("meet_plan", "Replacement transcript").await;
        let state = fixture.questions.state().unwrap();
        assert_eq!(state["ask"], json!({"history":[],"busy":false}));
        assert!(!state.to_string().contains("Retired"));
        fixture.select("meet_other").await;
        assert_eq!(
            fixture.questions.state().unwrap()["ask"],
            json!({"history":[reply],"busy":false})
        );
        fixture.close().await;
    })
    .await;
}
