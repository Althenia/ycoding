use super::VideoGen;
use crate::{
    exec, job,
    platform::{
        self,
        computer::Future,
        git,
        interaction::{self, Driver, Operation},
    },
    process::guardrails::{CustomLayer, Guardrails, Settings},
    resources::attachment_store,
    session::store::Service,
    test_support,
    tools::{
        builtin::{filesystem::Paths, native},
        context::{Context, policy::LeafPolicy},
        policy::{Authority, Publisher, permissions::Permissions},
        registry::{Failure, Tool},
    },
};
use futures_channel::oneshot;
use futures_util::FutureExt;
use see::sync as watch;
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::{
        Arc, LazyLock, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};
use ycoding_schema::{
    DomainEncode, JsonValue, guardrail, llm::ToolContent, permission, project_id::ProjectId,
    prompt::FileAttachment, schema::Int, tool_invocation,
};
use ycoding_store::{
    Store,
    session::{Message, MessageTable, SessionTable},
};

const OWNER: &str = "ses_one";
const OTHER: &str = "ses_two";
const TARGET: &str = "10000000-0000-4000-8000-000000000001";
const LEASE: &str = "10000000-0000-4000-8000-000000000002";
const URL: &str = "https://labs.google/fx/tools/flow";
const ACCOUNT: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const PROJECT: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const ITEM: &str = "cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc";
const PROOF: &str = "dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd";
const OTHER_ACCOUNT: &str = "eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee";
const EDIT_ITEM: &str = "1111111111111111111111111111111111111111111111111111111111111111";
const EXTEND_ITEM: &str = "2222222222222222222222222222222222222222222222222222222222222222";
const EDIT_PROOF: &str = "3333333333333333333333333333333333333333333333333333333333333333";
const EXTEND_PROOF: &str = "4444444444444444444444444444444444444444444444444444444444444444";
const PROMPT: &str = "private-marker: a red paper sailboat on a quiet pond";
const FIRST: &[u8] = include_bytes!("../../../resources/image/small.png");
const LAST: &[u8] = include_bytes!("../../../resources/image/noise.jpg");
const LOCAL: &str = "private-marker.jpg";
const COPY: &str = "copy.mp4";
const RETRY: &str = "retry.mp4";
const LIMIT: Duration = Duration::from_secs(12);

type Outcome = Result<Value, Failure>;
type Invocation = exec::TaskHandle<Outcome>;

async fn within<T>(future: impl std::future::Future<Output = T>) -> T {
    exec::timeout(LIMIT, future)
        .await
        .expect("video operation exceeded its test deadline")
}

fn generate() -> Value {
    json!({"operation":"generate","route":"flow","prompt":PROMPT,"duration":3,"resolution":"360p","audio":false})
}

fn settings(op: &str) -> Value {
    if op == "reference" {
        return json!({"operation":"reference","model":"veo_3_1_lite","duration":8,"resolution":"720p","aspectRatio":"16:9","outputs":1,"audio":true});
    }
    json!({"operation":op,"model":"omni_flash_1_2","duration":3,"resolution":"360p","aspectRatio":"16:9","outputs":1,"audio":false})
}

fn ready(op: &str) -> Value {
    json!({"state":"ready","account":ACCOUNT,"project":PROJECT,"settings":settings(op),"estimate":7,"remaining":23,"subscription":true,"paid":false})
}

fn check_public(text: &str) {
    for private in [
        PROMPT,
        "private-marker",
        ACCOUNT,
        OTHER_ACCOUNT,
        PROJECT,
        ITEM,
        EDIT_ITEM,
        EXTEND_ITEM,
        PROOF,
        EDIT_PROOF,
        EXTEND_PROOF,
        "https://",
        "data:",
        "base64,",
        "ycoding-attachment://",
    ] {
        assert!(
            !text.contains(private),
            "private Flow input leaked into public output"
        );
    }
}

fn receipt(structured: &JsonValue, content: &[ToolContent]) -> Value {
    static VALID: LazyLock<jsonschema::Validator> = LazyLock::new(|| {
        let contract: Value = serde_json::from_str(include_str!("../video_gen.tool.json")).unwrap();
        jsonschema::validator_for(&contract["outputSchema"]).unwrap()
    });
    let result = native::to_serde(structured).unwrap();
    check_public(&result.to_string());
    assert!(VALID.is_valid(&result), "out-of-contract video receipt");
    for part in content {
        let ToolContent::Text(part) = part else {
            panic!("media must not be embedded in tool results")
        };
        check_public(part.text.as_str().unwrap());
    }
    result["video"].clone()
}

fn rejected(result: Outcome) -> String {
    let Err(Failure::Tool { message, .. }) = result else {
        panic!("expected a local video tool failure")
    };
    assert!(!message.trim().is_empty());
    check_public(&message);
    message
}

fn hex(value: &Value, len: usize) -> &str {
    let id = value.as_str().unwrap();
    assert_eq!(id.len(), len);
    assert!(
        id.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    );
    id
}

struct Step {
    packet: Value,
    reply: oneshot::Sender<Value>,
}

impl Step {
    fn check(&self, job: &str, kind: &str, mut fields: Value) {
        fields["jobID"] = json!(job);
        fields["kind"] = json!(kind);
        if !matches!(kind, "prepare" | "uploadChunk" | "uploadEnd") {
            fields["account"] = json!(ACCOUNT);
            fields["project"] = json!(PROJECT);
        }
        assert!(self.packet == fields, "unexpected {kind} payload or scope");
    }

    fn answer(self, response: Value) {
        assert!(
            self.reply.send(response).is_ok(),
            "Flow request was abandoned"
        );
    }
}

#[derive(Default)]
struct Trace {
    calls: Vec<String>,
    progress: Vec<Value>,
    observed: Option<(u64, Value)>,
    staged: Option<(Value, Value)>,
    attached: bool,
    grants: usize,
    revision: u64,
}

struct Chrome {
    send: async_channel::Sender<Step>,
    trace: Mutex<Trace>,
}

fn target() -> Value {
    json!({"kind":"chrome-owned","id":TARGET,"label":"Synthetic Flow","url":URL,"origin":"https://labs.google","pathname":"/fx/tools/flow"})
}

impl Driver for Chrome {
    fn platform(&self) -> &'static str {
        "chrome"
    }
    fn supports_flow(&self) -> bool {
        true
    }

    fn call(
        &self,
        operation: Operation,
        input: Value,
        _: watch::Receiver<bool>,
    ) -> Future<'_, Result<Value, interaction::Error>> {
        Box::pin(async move {
            let mut trace = self.trace.lock().unwrap();
            Ok(match operation {
                Operation::Inventory => {
                    assert_eq!(input["sessionID"], OWNER);
                    assert_eq!(
                        input["selection"],
                        json!({"platform":"chrome","mode":"owned","url":URL})
                    );
                    assert_eq!(input["purpose"], "attach");
                    assert!(input.get("control").is_none());
                    trace.grants += 1;
                    json!([target()])
                }
                Operation::Attach => {
                    assert!(!trace.attached);
                    assert_eq!(input["target"], target());
                    assert_eq!(input["proof"]["sessionID"], OWNER);
                    assert_eq!(input["proof"]["targetID"], TARGET);
                    trace.attached = true;
                    json!({"id":LEASE})
                }
                Operation::Observe => {
                    assert!(trace.attached);
                    assert_eq!(input["id"], LEASE);
                    assert!(
                        input["flowJobID"]
                            .as_str()
                            .is_some_and(|job| job.starts_with("vid_"))
                    );
                    trace.revision += 1;
                    trace.observed = Some((trace.revision, input["flowJobID"].clone()));
                    json!({"revision":trace.revision,"pathname":"/fx/tools/flow","elements":[]})
                }
                Operation::Detach => {
                    assert_eq!(input["id"], LEASE);
                    assert!(trace.attached);
                    trace.attached = false;
                    trace.observed = None;
                    trace.staged = None;
                    Value::Null
                }
                _ => panic!(
                    "unexpected generic browser operation: {}",
                    operation.as_str()
                ),
            })
        })
    }

    fn flow(
        &self,
        mut input: Value,
        _: watch::Receiver<bool>,
    ) -> Future<'_, Result<Value, interaction::Error>> {
        Box::pin(async move {
            let packet = input["flow"].take();
            let kind = packet["kind"].as_str().unwrap();
            {
                let mut trace = self.trace.lock().unwrap();
                trace.calls.push(kind.to_owned());
                assert!(trace.attached);
                assert_eq!(input["id"], LEASE);
                let (revision, job) = trace
                    .observed
                    .clone()
                    .expect("typed step needs a fresh observation");
                assert_eq!(input["revision"], revision);
                assert_eq!(packet["jobID"], job);
                if kind == "stage" {
                    assert!(
                        trace
                            .staged
                            .replace((job.clone(), packet["settings"].clone()))
                            .is_none()
                    );
                }
                if kind == "submit" {
                    let (staged_job, expected) =
                        trace.staged.take().expect("submit without a staged job");
                    assert_eq!(staged_job, job);
                    assert!(
                        trace.progress.iter().any(|video| video["jobID"] == job
                            && video["estimatedCredits"] == 7
                            && [
                                "operation",
                                "model",
                                "duration",
                                "resolution",
                                "aspectRatio",
                                "audio"
                            ]
                            .iter()
                            .all(|&field| video[field] == expected[field])),
                        "submit preceded the effective settings and credit estimate"
                    );
                }
                if !matches!(kind, "uploadStart" | "uploadChunk") {
                    trace.observed = None;
                }
            }
            let (reply, response) = oneshot::channel();
            self.send
                .send(Step { packet, reply })
                .await
                .map_err(|_| interaction::Error("disconnected"))?;
            response
                .await
                .map_err(|_| interaction::Error("target_lost"))
        })
    }
}

fn allow(action: &str, resource: &str) -> permission::Rule {
    permission::Rule {
        action: action.into(),
        resource: resource.into(),
        effect: permission::Effect("allow".into()),
    }
}

fn private_dir(path: &Path) {
    let mut dir = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        dir.mode(0o700);
    }
    dir.create(path).unwrap();
}

struct Fixture {
    root: PathBuf,
    store: Store,
    rules: Arc<Mutex<permission::Ruleset>>,
    tool: Arc<VideoGen>,
    native: interaction::Native,
    chrome: Arc<Chrome>,
    steps: async_channel::Receiver<Step>,
    sequence: AtomicU64,
}

impl Fixture {
    async fn new() -> Self {
        Self::with_guard(None).await
    }

    async fn with_guard(deny: Option<(&'static str, &'static str)>) -> Self {
        let store = test_support::store();
        let root = exec::spawn_blocking(|| {
            let root = fs::canonicalize(std::env::temp_dir())
                .unwrap()
                .join(platform::identifier("video-settle-").unwrap());
            for path in [
                &root,
                &root.join("project"),
                &root.join("data"),
                &root.join("Downloads"),
                &root.join("Downloads/YCoding"),
            ] {
                private_dir(path);
            }
            root
        })
        .await
        .unwrap();
        let paths = Arc::new(Paths {
            directory: root.join("project"),
            data: root.join("data"),
            git: Arc::new(git::Service::new(1024 * 1024)),
        });
        let directory = paths.directory.to_str().unwrap().to_owned();
        store
            .submit(move |tx| {
                for id in [OWNER, OTHER] {
                    let mut record = test_support::record(id);
                    record.directory = directory.as_str().into();
                    SessionTable::put(tx, &record)?;
                }
                Ok(())
            })
            .unwrap()
            .await
            .unwrap();
        let mut grants = vec![
            allow("read", LOCAL),
            allow("edit", COPY),
            allow("read", COPY),
            allow("edit", RETRY),
        ];
        for resource in ["flow", "status", "cancel", "resume", "save"] {
            grants.push(allow("video_gen", resource));
        }
        for action in [
            "interaction",
            "browser_read",
            "browser_interact",
            "browser_irreversible",
        ] {
            grants.push(allow(action, URL));
        }
        let rules = Arc::new(Mutex::new(grants));
        let configured = rules.clone();
        let authority = Authority {
            store: store.client(),
            agents: Arc::new(move |_| Some(("build".into(), configured.lock().unwrap().clone()))),
        };
        let publish: Publisher = Arc::new(|event| {
            assert_eq!(
                event.type_, "guardrail.decided",
                "unexpected interactive request"
            );
            Ok(())
        });
        let policy = Arc::new(LeafPolicy {
            permissions: Permissions::new(
                authority.clone(),
                ProjectId::new("prj_one").unwrap(),
                publish.clone(),
            ),
            guardrails: Guardrails::new(
                authority,
                Settings {
                    enabled: true,
                    workdir: paths.directory.to_str().unwrap().into(),
                    limits: Default::default(),
                    custom: Arc::new(move || {
                        deny.map(|(action, resource)| CustomLayer {
                            rules: vec![guardrail::Rule {
                                id: "deny-video".into(),
                                source: guardrail::RuleSource::Custom,
                                decision: guardrail::RuleDecision::Deny,
                                actions: vec![action.into()],
                                resources: vec![resource.into()],
                                priority: Int::new(1).unwrap(),
                                reason: "Fixture policy".into(),
                            }],
                            invalid_files: vec![],
                        })
                        .into_iter()
                        .collect()
                    }),
                },
                publish,
            ),
        });
        let (send, steps) = async_channel::bounded(1);
        let chrome = Arc::new(Chrome {
            send,
            trace: Mutex::default(),
        });
        let authority = interaction::Authority::new(interaction::Options::default());
        let native = authority.register("chrome", chrome.clone()).unwrap();
        let tool = Arc::new(VideoGen {
            attachments: Arc::new(attachment_store::Store::new(paths.data.clone()).unwrap()),
            paths,
            files: Arc::default(),
            policy,
            sessions: Service::new(store.client()),
            authority,
            jobs: job::Jobs::new(),
            notices: None,
            downloads: root.join("Downloads"),
        });
        assert_eq!(tool.permission(), Some("video_gen"));
        Self {
            root,
            store,
            rules,
            tool,
            native,
            chrome,
            steps,
            sequence: AtomicU64::new(0),
        }
    }

    fn deny(&self, action: &str, resource: &str) {
        let mut rule = allow(action, resource);
        rule.effect = permission::Effect("deny".into());
        self.rules.lock().unwrap().push(rule);
    }

    fn context(&self, owner: &str) -> Context {
        let id = self.sequence.fetch_add(1, Ordering::Relaxed);
        let mut context =
            Context::new(owner, "build", "msg_video", &format!("call_video_{id}")).unwrap();
        let chrome = self.chrome.clone();
        context.progress = Some(Arc::new(move |progress| {
            let video = receipt(&JsonValue::Object(progress.structured), &progress.content);
            chrome.trace.lock().unwrap().progress.push(video);
            Box::pin(async {})
        }));
        context
    }

    fn begin(&self, value: Value, ctx: Context) -> Invocation {
        let tool = self.tool.clone();
        exec::spawn(async move {
            let result = tool.settle(native::to_json(&value).unwrap(), ctx).await;
            if let Err(error) = &result {
                check_public(&format!("{error:?}"));
            }
            result.map(|out| receipt(&out.structured, &out.content))
        })
    }

    async fn invoke(&self, request: Value, ctx: Context) -> Outcome {
        within(self.begin(request, ctx)).await.unwrap()
    }

    async fn candidate(&self, request: Value, ctx: Context) -> (Invocation, String) {
        let mut pending = self.native.subscribe().unwrap();
        let mut invocation = self.begin(request, ctx);
        let (key,grant) = within(async {
            futures_util::select_biased! {
                grant = pending.recv().fuse() => grant.unwrap(),
                result = (&mut invocation).fuse() => panic!("settle ended before a Flow grant: {result:?}"),
            }
        }).await;
        assert_eq!(key, "chrome");
        assert_eq!(grant["sessionID"], OWNER);
        (
            invocation,
            grant["candidateID"].as_str().unwrap().to_owned(),
        )
    }

    async fn grant(&self, request: Value, ctx: Context) -> Invocation {
        let (invocation, candidate) = self.candidate(request, ctx).await;
        assert_eq!(
            within(self.native.inventory(&candidate)).await,
            vec![target()]
        );
        assert!(within(self.native.approve(json!({"candidateID":candidate,"sessionID":OWNER,"targetID":TARGET,"authorization":"synthetic-fixture"}))).await);
        invocation
    }

    async fn step(&self, kind: &str) -> Step {
        let next = within(self.steps.recv()).await.unwrap();
        assert_eq!(next.packet["kind"], kind);
        next
    }

    fn count(&self, kind: &str) -> usize {
        self.chrome
            .trace
            .lock()
            .unwrap()
            .calls
            .iter()
            .filter(|c| c.as_str() == kind)
            .count()
    }

    async fn control(&self, action: &str, job: &str) -> Outcome {
        self.invoke(json!({"operation":action,"jobID":job}), self.context(OWNER))
            .await
    }

    async fn status(&self, job: &str) -> Value {
        let result = self.control("status", job).await.unwrap();
        assert_eq!(result["jobID"], job);
        result
    }

    async fn wait(&self, job: &str, stage: &str) -> Value {
        let done = self.tool.jobs.wait(job, Some(LIMIT)).await;
        assert!(!done.timed_out, "video job did not finish");
        let info = done.info.expect("video job missing from Jobs");
        assert_ne!(info.status, job::Status::Running);
        assert_eq!(info.id, job);
        check_public(&json!([info.title, info.output, info.error, info.metadata]).to_string());
        let status = self.status(job).await;
        assert_eq!(status["stage"], stage);
        if stage != "completed" {
            assert!(status.get("original").is_none() && status.get("poster").is_none());
        }
        status
    }

    async fn finish(self, grants: usize, submits: usize) {
        assert!(self.native.pending().is_empty());
        assert!(self.tool.policy.permissions.list().is_empty());
        assert!(self.tool.policy.guardrails.list_ordered().is_empty());
        assert!(
            self.tool
                .jobs
                .list()
                .iter()
                .all(|j| j.status != job::Status::Running)
        );
        assert_eq!(self.count("submit"), submits);
        assert!(self.steps.is_empty(), "unexpected unconsumed Flow call");
        within(self.tool.jobs.shutdown()).await.unwrap();
        within(self.tool.authority.shutdown()).await.unwrap();
        let trace = self.chrome.trace.lock().unwrap();
        assert_eq!(trace.grants, grants);
        assert!(!trace.attached);
        if grants == 0 {
            assert!(trace.calls.is_empty());
        }
    }

    async fn attempt(&self, outcome: Option<&'static str>) {
        let client = self.store.client();
        let (row, duplicate, foreign) = exec::spawn_read_blocking(move || {
            let snapshot = client.snapshot().unwrap();
            let request = |session: &str, number| {
                ycoding_store::resources::request_by_number(&snapshot, &session.into(), number)
                    .unwrap()
            };
            (request(OWNER, 1), request(OWNER, 2), request(OTHER, 1))
        })
        .await
        .unwrap();
        assert!(foreign.is_none());
        assert!(duplicate.is_none(), "duplicate provider attempt");
        let Some(outcome) = outcome else {
            assert!(row.is_none(), "not submitted or not yet settled");
            return;
        };
        let row = row.expect("missing settled Flow request");
        assert_eq!(row.route_id.as_str(), Some("flow"));
        assert_eq!(row.source.as_str(), Some("prompt"));
        assert_eq!(row.outcome.unwrap().as_str(), Some(outcome));
        assert_eq!(row.attempts, 1);
        let model = row.model.domain().unwrap();
        assert_eq!(model.provider_id.0.as_str(), Some("flow"));
        assert_eq!(model.id.as_str(), Some("omni_flash_1_2"));
        assert!(model.profile.is_none() && model.variant.is_none());
        assert_eq!(row.usage_reported, Some(0));
        assert!(row.cost.is_none() && row.connection_identity_digest.is_none());
        assert!(row.timing.is_none());
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.tool.jobs.close();
        self.native.disconnect();
        fs::remove_dir_all(&self.root).unwrap();
    }
}

impl Fixture {
    async fn frames(&self) -> Value {
        let attachments = self.tool.attachments.clone();
        let content = exec::spawn_blocking(move || attachments.import(FIRST).unwrap())
            .await
            .unwrap();
        let uri = attachment_store::managed_uri(&content);
        let descriptor = FileAttachment {
            content,
            mime: "image/png".into(),
            name: Some("private-marker.png".into()),
            description: None,
            mention: None,
        };
        let data = json!({"time":{"created":1},"agent":"build","model":{"providerID":"local","id":"fixture"},
        "content":[{"type":"tool","id":"create","name":"image_gen","executed":false,"time":{"created":1,"ran":2,"completed":3},
            "state":{"status":"completed","input":{},"content":[],"structured":{"image":{
                "uri":uri,"file":native::to_serde(&descriptor.encode()).unwrap(),"provider":"nano_banana","operation":"generate",
                "width":8,"height":6,"transparent":false
            }}}}]});
        let row = Message {
            id: "msg_frame".into(),
            session_id: OWNER.into(),
            type_: "assistant".into(),
            seq: 1,
            time_created: 1,
            time_updated: 3,
            data: native::to_json(&data).unwrap(),
        };
        row.info().unwrap();
        self.store
            .submit(move |tx| MessageTable::insert(tx, &row))
            .unwrap()
            .await
            .unwrap();
        exec::fs::write(self.tool.paths.directory.join(LOCAL), LAST)
            .await
            .unwrap();
        let mut request = generate();
        request["operation"] = json!("animate");
        request["inputs"] =
            json!([{"role":"first","attachmentURI":uri},{"role":"last","path":LOCAL}]);
        request
    }

    async fn preparation(&self, request: Value, ctx: Context) -> (Invocation, String, Step) {
        let operation = request["operation"].as_str().unwrap().to_owned();
        let pending = self.grant(request, ctx).await;
        let prepare = self.step("prepare").await;
        let job = prepare.packet["jobID"].as_str().unwrap().to_owned();
        hex(&json!(job.strip_prefix("vid_").unwrap()), 32);
        prepare.check(&job, "prepare", json!({"settings":settings(&operation)}));
        (pending, job, prepare)
    }

    async fn accepted(&self, request: Value, ctx: Context) -> String {
        let operation = request["operation"].as_str().unwrap().to_owned();
        let (pending, job, prepare) = self.preparation(request, ctx).await;
        prepare.answer(ready(&operation));
        let accepted = within(pending).await.unwrap().unwrap();
        assert_eq!(accepted["jobID"], job);
        assert_eq!(accepted["operation"], operation);
        assert_eq!(accepted["route"], "flow");
        assert_eq!(accepted["estimatedCredits"], 7);
        assert!(accepted.get("confirmedCredits").is_none());
        assert_eq!(
            self.tool.jobs.get(&job).unwrap().status,
            job::Status::Running
        );
        job
    }

    async fn submit(&self, job: &str, operation: &str, inputs: Value) -> Step {
        self.stage_and_submit(job, operation, inputs, PROMPT, PROOF, 1)
            .await
    }

    async fn stage_and_submit(
        &self,
        job: &str,
        operation: &str,
        inputs: Value,
        prompt: &str,
        proof: &str,
        submissions: usize,
    ) -> Step {
        let stage = self.step("stage").await;
        stage.check(
            job,
            "stage",
            json!({"settings":settings(operation),"prompt":prompt,"estimate":7,"inputs":inputs}),
        );
        stage.answer(json!({"state":"staged","proof":proof}));
        let submit = self.step("submit").await;
        submit.check(job, "submit", json!({"proof":proof}));
        assert_eq!(self.count("submit"), submissions);
        let status = self.status(job).await;
        assert_eq!(status["stage"], "submitting");
        assert_eq!(status["estimatedCredits"], 7);
        assert!(status.get("confirmedCredits").is_none());
        submit
    }

    async fn tracking(&self) -> (String, Step) {
        self.tracking_request(generate()).await
    }

    async fn tracking_request(&self, request: Value) -> (String, Step) {
        let job = self.accepted(request, self.context(OWNER)).await;
        let submit = self.submit(&job, "generate", json!([])).await;
        submit.answer(json!({"state":"submitted","item":ITEM}));
        let track = self.step("track").await;
        track.check(&job, "track", json!({"item":ITEM}));
        (job, track)
    }

    async fn resume_prepare(&self, job: &str) -> (Invocation, Step) {
        let pending = self
            .grant(
                json!({"operation":"resume","jobID":job}),
                self.context(OWNER),
            )
            .await;
        let prepare = self.step("prepare").await;
        prepare.check(
            job,
            "prepare",
            json!({"resume":true,"account":ACCOUNT,"project":PROJECT,"settings":settings("generate")}),
        );
        (pending, prepare)
    }

    async fn resume(&self, job: &str) {
        let (pending, prepare) = self.resume_prepare(job).await;
        prepare.answer(json!({"state":"ready","account":ACCOUNT,"project":PROJECT}));
        assert_eq!(within(pending).await.unwrap().unwrap()["jobID"], job);
    }

    async fn reload(&mut self) {
        assert!(
            self.tool
                .jobs
                .list()
                .iter()
                .all(|j| j.status != job::Status::Running)
        );
        within(self.tool.jobs.shutdown()).await.unwrap();
        within(self.tool.authority.shutdown()).await.unwrap();
        let authority = interaction::Authority::new(interaction::Options::default());
        self.native = authority.register("chrome", self.chrome.clone()).unwrap();
        self.tool = Arc::new(VideoGen {
            paths: self.tool.paths.clone(),
            files: Arc::default(),
            policy: self.tool.policy.clone(),
            sessions: Service::new(self.store.client()),
            attachments: self.tool.attachments.clone(),
            authority,
            jobs: job::Jobs::new(),
            notices: None,
            downloads: self.tool.downloads.clone(),
        });
        assert!(self.tool.jobs.list().is_empty());
    }
}

#[compio::test]
async fn invalid_or_unverified_operations_and_stale_callers_never_request_a_grant() {
    let f = Fixture::new().await;
    let mut requests = f.native.subscribe().unwrap();
    for value in [
        json!({}),
        json!({"operation":"generate","prompt":" \t"}),
        json!({"operation":"generate","prompt":PROMPT,"outputs":2}),
        json!({"operation":"edit","model":"veo_3_1_lite","prompt":PROMPT,"inputs":[{"role":"source","path":"private-marker.mp4"}]}),
        json!({"operation":"animate","prompt":PROMPT,"inputs":[{"role":"last","path":LOCAL}]}),
        json!({"operation":"generate","prompt":PROMPT,"route":"acp"}),
    ] {
        let message = rejected(f.invoke(value.clone(), f.context(OWNER)).await);
        if value["route"] == "acp" {
            assert!(message.to_ascii_lowercase().contains("acp"));
        }
    }
    let cancelled = f.context(OWNER);
    cancelled.cancellation.cancel();
    let mut stale = f.context(OWNER);
    stale.current = Some(Arc::new(|| Box::pin(async { Err(Failure::Cancelled) })));
    for ctx in [cancelled, stale] {
        assert_eq!(f.invoke(generate(), ctx).await, Err(Failure::Cancelled));
    }
    let mut external = f.context(OWNER);
    external.source = tool_invocation::Source::External(tool_invocation::ExternalSource {
        invocation_id: external.invocation_id.clone(),
    });
    rejected(f.invoke(generate(), external).await);
    assert!(requests.try_recv().is_err());
    assert!(f.tool.jobs.list().is_empty());
    f.finish(0, 0).await;
}

#[compio::test]
async fn session_policy_and_guardrails_block_access_before_the_browser_grant() {
    for (action, resource, guard) in [
        ("video_gen", "flow", false),
        ("interaction", URL, false),
        ("video_gen", "flow", true),
        ("browser_owned_open", URL, true),
    ] {
        let f = Fixture::with_guard(guard.then_some((action, resource))).await;
        if !guard {
            f.deny(action, resource);
        }
        let mut requests = f.native.subscribe().unwrap();
        let denial = rejected(f.invoke(generate(), f.context(OWNER)).await).to_ascii_lowercase();
        assert!(
            [
                "permission",
                "denied",
                "guardrail",
                "blocked",
                "policy",
                "rejected"
            ]
            .iter()
            .any(|word| denial.contains(*word)),
            "{action} must be a policy failure"
        );
        assert!(
            requests.try_recv().is_err(),
            "{action} denied but a tab was requested"
        );
        assert!(f.chrome.trace.lock().unwrap().progress.is_empty());
        f.finish(0, 0).await;
    }
}

#[compio::test]
async fn account_credit_and_setting_failures_prevent_upload_stage_and_submit() {
    let mut credits = ready("animate");
    credits["remaining"] = json!(6);
    let mut paid = ready("animate");
    paid["paid"] = json!(true);
    let mut changed = ready("animate");
    changed["settings"]["duration"] = json!(4);
    for result in [
        json!({"state":"failed","code":"account"}),
        json!({"state":"failed","code":"credits"}),
        credits,
        paid,
        changed,
    ] {
        let f = Fixture::new().await;
        let input = f.frames().await;
        let (pending, _, prepare) = f.preparation(input, f.context(OWNER)).await;
        prepare.answer(result);
        rejected(within(pending).await.unwrap());
        assert_eq!(f.chrome.trace.lock().unwrap().calls, ["prepare"]);
        f.finish(1, 0).await;
    }
}

#[compio::test]
async fn media_telemetry_direct_video_failure_is_recorded_once_after_reopen() {
    let mut f = Fixture::new().await;
    let (job, track) = f.tracking().await;
    f.attempt(None).await;
    track.answer(json!({"state":"failed","code":"generation"}));
    let failed = f.wait(&job, "failed").await;
    f.attempt(Some("failed")).await;
    f.reload().await;
    assert_eq!(f.status(&job).await, failed);
    rejected(f.control("resume", &job).await);
    f.attempt(Some("failed")).await;
    f.finish(1, 1).await;
}

#[compio::test]
async fn media_telemetry_nested_video_has_one_attempt_owned_by_the_leaf() {
    use crate::resources::{config::Roots, tool_output_store};
    use crate::tools::registry::{Options, Registry};
    let f = Fixture::new().await;
    let roots = Roots::development(&f.root).unwrap();
    let registry = Registry::new(
        Arc::new(tool_output_store::Store::new(&roots)),
        None,
        Default::default(),
        Arc::new(|a, b| a.cmp(b)),
    );
    let _scope = registry
        .register(
            vec![("video_gen".into(), f.tool.clone())],
            Options::direct(),
        )
        .unwrap();
    let tools = registry.materialize(&[]);
    let mut ctx = f.context(OWNER);
    let chrome = f.chrome.clone();
    ctx.progress = Some(Arc::new(move |progress| {
        let fields = native::to_serde(&JsonValue::Object(progress.structured)).unwrap();
        let leaf = &fields["toolCalls"][0];
        if leaf["name"] == "video_gen"
            && leaf["status"] == "running"
            && !leaf["structured"].is_null()
        {
            let video = receipt(
                &native::to_json(&leaf["structured"]).unwrap(),
                &progress.content,
            );
            chrome.trace.lock().unwrap().progress.push(video);
        }
        Box::pin(async {})
    }));
    let value =
        native::to_json(&json!({"code":format!("return await tools.video_gen({})", generate())}))
            .unwrap();
    let mut pending = f.native.subscribe().unwrap();
    let mut call = exec::spawn(async move {
        let reply = tools
            .invoke("execute", value, ctx)
            .await
            .unwrap()
            .output
            .unwrap();
        let fields = native::to_serde(&reply.structured).unwrap();
        let leaf = &fields["toolCalls"][0];
        assert_eq!(leaf["status"], "completed");
        assert_eq!(leaf["name"], "video_gen");
        receipt(&native::to_json(&leaf["structured"]).unwrap(), &[])
    });
    let (_, grant) = within(async {
        futures_util::select_biased! {
            grant=pending.recv().fuse()=>grant.unwrap(),
            _=(&mut call).fuse()=>panic!("nested execution ended before requesting a grant"),
        }
    })
    .await;
    let candidate = grant["candidateID"].as_str().unwrap();
    assert_eq!(within(f.native.inventory(candidate)).await, vec![target()]);
    assert!(within(f.native.approve(json!({"candidateID":candidate,"sessionID":OWNER,"targetID":TARGET,"authorization":"synthetic-fixture"}))).await);
    let prepare = f.step("prepare").await;
    let job = prepare.packet["jobID"].as_str().unwrap().to_owned();
    prepare.answer(ready("generate"));
    let returned = within(call).await.unwrap();
    assert_eq!(returned["jobID"], job);
    assert_eq!(returned["estimatedCredits"], 7);
    f.attempt(None).await;
    f.submit(&job, "generate", json!([]))
        .await
        .answer(json!({"state":"submitted","item":ITEM}));
    let track = f.step("track").await;
    track.check(&job, "track", json!({"item":ITEM}));
    track.answer(json!({"state":"complete","item":ITEM,"credits":0}));
    let download = f.step("download").await;
    assert_eq!(f.status(&job).await["confirmedCredits"], 0);
    f.attempt(Some("completed")).await;
    download.answer(json!({"state":"failed","code":"unsupported"}));
    f.wait(&job, "failed").await;
    f.attempt(Some("completed")).await;
    f.finish(1, 1).await;
}

#[compio::test]
async fn ambiguous_submission_is_owned_and_idempotent_but_never_replayed() {
    let mut f = Fixture::new().await;
    let ctx = f.context(OWNER);
    let job = f.accepted(generate(), ctx.clone()).await;
    let submit = f.submit(&job, "generate", json!([])).await;
    submit.answer(json!({"state":"uncertain"}));
    let uncertain = f.wait(&job, "uncertain").await;
    assert_eq!(uncertain["remoteMayContinue"], true);
    assert!(uncertain.get("confirmedCredits").is_none());
    assert_eq!(f.count("track"), 0);
    f.reload().await;
    assert_eq!(f.status(&job).await, uncertain);
    assert_eq!(
        f.invoke(generate(), ctx.clone()).await.unwrap()["jobID"],
        job
    );
    let mut altered = generate();
    altered["prompt"] = json!("A different private-marker prompt");
    rejected(f.invoke(altered, ctx).await);
    rejected(f.control("resume", &job).await);
    for action in ["status", "resume", "save", "cancel"] {
        let mut input = json!({"operation":action,"jobID":job});
        if action == "save" {
            input["savePath"] = json!(COPY);
        }
        rejected(f.invoke(input, f.context(OTHER)).await);
    }
    assert_eq!(f.status(&job).await, uncertain);
    assert!(f.tool.jobs.list().is_empty());
    assert!(
        !exec::fs::try_exists(f.tool.paths.directory.join(COPY))
            .await
            .unwrap()
    );
    assert_eq!(
        f.chrome.trace.lock().unwrap().calls,
        ["prepare", "stage", "submit"]
    );
    f.finish(1, 1).await;
}

#[compio::test]
async fn provider_failure_after_acceptance_does_not_download_or_generate_again() {
    let f = Fixture::new().await;
    let (job, track) = f.tracking().await;
    track.answer(json!({"state":"generating","item":ITEM,"progress":37}));
    let next = f.step("track").await;
    next.check(&job, "track", json!({"item":ITEM}));
    let running = f.status(&job).await;
    assert_eq!(running["stage"], "generating");
    assert_eq!(running["progress"], 37);
    next.answer(json!({"state":"failed","code":"generation"}));
    let failed = f.wait(&job, "failed").await;
    assert!(failed["revision"].as_u64().unwrap() > running["revision"].as_u64().unwrap());
    assert!(failed["code"].as_str().is_some_and(|s| !s.is_empty()));
    assert_eq!(f.status(&job).await, failed);
    assert_eq!(
        f.chrome.trace.lock().unwrap().calls,
        ["prepare", "stage", "submit", "track", "track"]
    );
    f.finish(1, 1).await;
}

async fn uploaded_images(f: &Fixture, job: &str, roles: [&str; 2]) -> Value {
    let mut staged = vec![];
    let mut transfers = Vec::new();
    for (index, (role, mime, bytes)) in [
        (roles[0], "image/png", FIRST),
        (roles[1], "image/jpeg", LAST),
    ]
    .into_iter()
    .enumerate()
    {
        let digest = crate::cca::encoding::hex(&openssl::sha::sha256(bytes));
        let start = f.step("uploadStart").await;
        let transfer = hex(&start.packet["transferID"], 32).to_owned();
        assert!(!transfers.contains(&transfer));
        start.check(job,"uploadStart",json!({"transferID":transfer,"index":index,"role":role,"mime":mime,"bytes":bytes.len(),"digest":digest}));
        start.answer(json!({"state":"uploading","offset":0}));
        let chunk = f.step("uploadChunk").await;
        chunk.check(
            job,
            "uploadChunk",
            json!({"transferID":transfer,"offset":0,"data":openssl::base64::encode_block(bytes)}),
        );
        chunk.answer(json!({"state":"uploading","offset":bytes.len()}));
        let end = f.step("uploadEnd").await;
        end.check(job, "uploadEnd", json!({"transferID":transfer}));
        end.answer(json!({"state":"uploaded","index":index,"digest":digest}));
        transfers.push(transfer);
        staged.push(json!({"index":index,"role":role,"digest":digest}));
    }
    assert_eq!(f.count("uploadStart"), 2);
    assert_eq!(f.count("uploadChunk"), 2);
    assert_eq!(f.count("uploadEnd"), 2);
    Value::Array(staged)
}

#[compio::test]
async fn generated_first_frame_and_local_last_frame_arrive_in_order_under_distinct_transfers() {
    let f = Fixture::new().await;
    let mut input = f.frames().await;
    input["route"] = json!("auto");
    let job = f.accepted(input, f.context(OWNER)).await;
    let staged = uploaded_images(&f, &job, ["first", "last"]).await;
    let submit = f.submit(&job, "animate", staged).await;
    submit.answer(json!({"state":"submitted"}));
    let track = f.step("track").await;
    track.check(&job, "track", json!({}));
    track.answer(json!({"state":"uncertain"}));
    let result = f.wait(&job, "uncertain").await;
    assert_eq!(result["operation"], "animate");
    assert_eq!(f.count("uploadStart"), 2);
    assert_eq!(f.count("uploadChunk"), 2);
    assert_eq!(f.count("uploadEnd"), 2);
    assert_eq!(f.count("download"), 0);
    assert_eq!(
        exec::fs::read(f.tool.paths.directory.join(LOCAL))
            .await
            .unwrap(),
        LAST
    );
    f.finish(1, 1).await;
}

#[compio::test]
async fn foreign_attachment_and_denied_second_input_cannot_partially_upload() {
    let f = Fixture::new().await;
    let input = f.frames().await;
    let mut requests = f.native.subscribe().unwrap();
    rejected(f.invoke(input.clone(), f.context(OTHER)).await);
    f.deny("read", LOCAL);
    rejected(f.invoke(input, f.context(OWNER)).await);
    assert!(requests.try_recv().is_err());
    assert_eq!(
        exec::fs::read(f.tool.paths.directory.join(LOCAL))
            .await
            .unwrap(),
        LAST
    );
    f.finish(0, 0).await;
}

#[compio::test]
async fn veo_lite_requires_eight_seconds_for_references_and_preserves_both_reference_roles() {
    let f = Fixture::new().await;
    let mut request = f.frames().await;
    request["operation"] = json!("reference");
    request["model"] = json!("veo_3_1_lite");
    request["resolution"] = json!("720p");
    request["audio"] = json!(true);
    for input in request["inputs"].as_array_mut().unwrap() {
        input["role"] = json!("reference");
    }
    let mut requests = f.native.subscribe().unwrap();
    for duration in [4, 6] {
        request["duration"] = json!(duration);
        rejected(f.invoke(request.clone(), f.context(OWNER)).await);
    }
    assert!(requests.try_recv().is_err());
    assert!(f.tool.jobs.list().is_empty());
    request["duration"] = json!(8);
    let job = f.accepted(request, f.context(OWNER)).await;
    let inputs = uploaded_images(&f, &job, ["reference", "reference"]).await;
    let submit = f.submit(&job, "reference", inputs).await;
    submit.answer(json!({"state":"submitted","item":ITEM}));
    let track = f.step("track").await;
    track.check(&job, "track", json!({"item":ITEM}));
    track.answer(json!({"state":"failed","code":"generation"}));
    let result = f.wait(&job, "failed").await;
    assert_eq!(result["operation"], "reference");
    assert_eq!(result["model"], "veo_3_1_lite");
    assert_eq!(result["duration"], 8);
    assert_eq!(result["resolution"], "720p");
    assert_eq!(result["audio"], true);
    assert_eq!(
        f.chrome.trace.lock().unwrap().calls,
        [
            "prepare",
            "uploadStart",
            "uploadChunk",
            "uploadEnd",
            "uploadStart",
            "uploadChunk",
            "uploadEnd",
            "stage",
            "submit",
            "track"
        ]
    );
    f.finish(1, 1).await;
}

fn revision(operation: &str, source: Value) -> Value {
    let mut request = json!({"operation":operation,"route":"auto","model":"omni_flash_1_2","resolution":"360p","audio":false,"inputs":[source]});
    match operation {
        "edit" => {
            request["prompt"] =
                json!("private-marker: change the sail to blue, preserving the motion");
            request["duration"] = json!(3);
        }
        "extend" => {
            request["prompt"] = json!("private-marker: continue the motion across the pond");
            request["extendBy"] = json!(3);
        }
        _ => panic!("expected edit or extend"),
    }
    request
}

#[compio::test]
async fn missing_or_malformed_sources_cannot_start_a_job_or_acquire_a_tab() {
    let f = Fixture::new().await;
    let frames = f.frames().await;
    let mut requests = f.native.subscribe().unwrap();
    let path = f.tool.paths.directory.join(COPY);
    let local = json!({"role":"source","path":COPY});
    for operation in ["edit", "extend"] {
        for source in [
            json!({"role":"source"}),
            json!({"role":"source","jobID":"vid_not_an_id"}),
            json!({"role":"source","jobID":"vid_0123456789abcdef0123456789abcdef"}),
            json!({"role":"source","attachmentURI":frames["inputs"][0]["attachmentURI"]}),
            local.clone(),
        ] {
            rejected(
                f.invoke(revision(operation, source), f.context(OWNER))
                    .await,
            );
        }
    }
    assert!(!exec::fs::try_exists(&path).await.unwrap());
    for contents in [
        b"".as_slice(),
        b"<html>private-marker: download expired</html>",
        b"\x00\x00\x00\x20ftypisom",
        FIRST,
    ] {
        exec::fs::write(&path, contents).await.unwrap();
        rejected(
            f.invoke(revision("edit", local.clone()), f.context(OWNER))
                .await,
        );
        assert_eq!(exec::fs::read(&path).await.unwrap(), contents);
    }
    assert!(requests.try_recv().is_err());
    assert!(f.tool.jobs.list().is_empty());
    assert!(f.chrome.trace.lock().unwrap().progress.is_empty());
    f.finish(0, 0).await;
}

#[compio::test]
async fn a_refused_auto_job_cannot_fall_back_or_resubmit_on_replay() {
    let mut f = Fixture::new().await;
    let mut request = generate();
    request["route"] = json!("auto");
    let ctx = f.context(OWNER);
    let job = f.accepted(request.clone(), ctx.clone()).await;
    let submit = f.submit(&job, "generate", json!([])).await;
    submit.answer(json!({"state":"submitted","item":ITEM}));
    let track = f.step("track").await;
    track.check(&job, "track", json!({"item":ITEM}));
    track.answer(json!({"state":"failed","code":"policy"}));
    let refused = f.wait(&job, "failed").await;
    assert!(
        refused["code"]
            .as_str()
            .is_some_and(|reason| !reason.is_empty())
    );
    assert_eq!(refused["route"], "flow");
    assert!(refused.get("confirmedCredits").is_none());
    f.reload().await;
    let mut grants = f.native.subscribe().unwrap();
    let replay = f.invoke(request, ctx).await.unwrap();
    assert_eq!(replay["jobID"], job);
    assert_eq!(f.status(&job).await, refused);
    assert!(grants.try_recv().is_err());
    assert_eq!(
        f.chrome.trace.lock().unwrap().calls,
        ["prepare", "stage", "submit", "track"]
    );
    f.finish(1, 1).await;
}

#[compio::test]
async fn revocation_after_staging_blocks_the_irreversible_step() {
    let f = Fixture::new().await;
    let job = f.accepted(generate(), f.context(OWNER)).await;
    let stage = f.step("stage").await;
    stage.check(
        &job,
        "stage",
        json!({"settings":settings("generate"),"prompt":PROMPT,"estimate":7,"inputs":[]}),
    );
    f.deny("browser_irreversible", URL);
    stage.answer(json!({"state":"staged","proof":PROOF}));
    f.wait(&job, "failed").await;
    assert_eq!(f.chrome.trace.lock().unwrap().calls, ["prepare", "stage"]);
    f.finish(1, 0).await;
}

#[compio::test]
async fn cancel_during_staging_stops_locally_before_the_reply_and_never_submits() {
    let f = Fixture::new().await;
    let job = f.accepted(generate(), f.context(OWNER)).await;
    let stage = f.step("stage").await;
    stage.check(
        &job,
        "stage",
        json!({"settings":settings("generate"),"prompt":PROMPT,"estimate":7,"inputs":[]}),
    );
    let result = exec::timeout(Duration::from_secs(3), f.control("cancel", &job))
        .await
        .expect("cancel must not wait for the outstanding stage response")
        .unwrap();
    assert_eq!(result["jobID"], job);
    assert_eq!(result["stage"], "cancelled");
    assert_ne!(result["remoteMayContinue"], true);
    assert_eq!(f.count("cancel"), 0);
    assert_eq!(f.count("submit"), 0);
    let _ = stage.reply.send(json!({"state":"staged","proof":PROOF}));
    let ended = f.wait(&job, "cancelled").await;
    assert_ne!(ended["remoteMayContinue"], true);
    assert!(ended.get("confirmedCredits").is_none());
    assert_eq!(f.status(&job).await, ended);
    assert_eq!(f.chrome.trace.lock().unwrap().calls, ["prepare", "stage"]);
    f.finish(1, 0).await;
}

async fn cancel_while_tracking(
    f: &Fixture,
    job: &str,
    in_flight: Step,
    response: Value,
) -> Outcome {
    let (started, entered) = async_channel::bounded(1);
    let mut ctx = f.context(OWNER);
    ctx.current = Some(Arc::new(move || {
        let _ = started.try_send(());
        Box::pin(async { Ok(()) })
    }));
    let mut cancel = f.begin(json!({"operation":"cancel","jobID":job}), ctx);
    within(entered.recv()).await.unwrap();
    let _ = in_flight
        .reply
        .send(json!({"state":"generating","item":ITEM,"progress":23}));
    within(async {
        loop {
            let step=futures_util::select_biased! {
                step=f.steps.recv().fuse()=>step.unwrap(),
                _=(&mut cancel).fuse()=>panic!("cancel settled before a typed cancel acknowledgement"),
            };
            if step.packet["kind"]=="cancel" {
                step.check(job,"cancel",json!({"item":ITEM}));
                step.answer(response);
                break;
            }
            step.check(job,"track",json!({"item":ITEM}));
            let _ = step.reply.send(json!({"state":"generating","item":ITEM,"progress":23}));
        }
        cancel.await.unwrap()
    }).await
}

#[compio::test]
async fn only_the_owner_can_cancel_the_correlated_item_and_confirm_a_remote_stop() {
    let f = Fixture::new().await;
    let (job, track) = f.tracking().await;
    rejected(
        f.invoke(json!({"operation":"cancel","jobID":job}), f.context(OTHER))
            .await,
    );
    assert_eq!(f.count("cancel"), 0);
    let cancelled = cancel_while_tracking(&f, &job, track, json!({"state":"cancelled"}))
        .await
        .unwrap();
    assert_eq!(cancelled["stage"], "cancelled");
    assert_eq!(cancelled["jobID"], job);
    let result = f.wait(&job, "cancelled").await;
    assert_ne!(result["remoteMayContinue"], true);
    assert_eq!(f.status(&job).await, result);
    assert_eq!(f.count("cancel"), 1);
    assert_eq!(f.count("download"), 0);
    f.finish(1, 1).await;
}

#[compio::test]
async fn unsupported_remote_cancel_stops_locally_and_warns_remote_work_may_continue() {
    let f = Fixture::new().await;
    let (job, track) = f.tracking().await;
    let cancelled = cancel_while_tracking(
        &f,
        &job,
        track,
        json!({"state":"failed","code":"unsupported"}),
    )
    .await
    .unwrap();
    assert_eq!(cancelled["jobID"], job);
    assert_eq!(cancelled["stage"], "cancelled");
    assert_eq!(cancelled["remoteMayContinue"], true);
    let ended = f.wait(&job, "cancelled").await;
    assert_eq!(ended["remoteMayContinue"], true);
    assert_eq!(ended["estimatedCredits"], 7);
    assert!(ended.get("confirmedCredits").is_none());
    assert_eq!(f.status(&job).await, ended);
    assert_eq!(
        f.chrome
            .trace
            .lock()
            .unwrap()
            .calls
            .last()
            .map(String::as_str),
        Some("cancel")
    );
    assert_eq!(f.count("cancel"), 1);
    assert_eq!(f.count("download"), 0);
    f.finish(1, 1).await;
}

#[compio::test]
async fn lost_target_fences_late_results_and_owner_resume_only_observes_the_persisted_item() {
    let mut f = Fixture::new().await;
    let (job, track) = f.tracking().await;
    assert!(f.native.stop(LEASE, "target_lost"));
    let interrupted = f.wait(&job, "interrupted").await;
    assert_eq!(interrupted["remoteMayContinue"], true);
    assert!(
        track
            .reply
            .send(json!({"state":"complete","item":ITEM,"credits":7}))
            .is_err()
    );
    f.reload().await;
    assert_eq!(f.status(&job).await, interrupted);
    let resume = json!({"operation":"resume","jobID":job});
    rejected(f.invoke(resume, f.context(OTHER)).await);
    f.resume(&job).await;
    let resumed = f.step("track").await;
    resumed.check(&job, "track", json!({"item":ITEM}));
    resumed.answer(json!({"state":"failed","code":"generation"}));
    let failed = f.wait(&job, "failed").await;
    assert!(failed["revision"].as_u64().unwrap() > interrupted["revision"].as_u64().unwrap());
    assert_eq!(
        f.chrome.trace.lock().unwrap().calls,
        ["prepare", "stage", "submit", "track", "prepare", "track"]
    );
    f.finish(2, 1).await;
}

#[compio::test]
async fn refused_renewal_and_changed_account_cannot_resume_or_replace_the_original_item() {
    let mut f = Fixture::new().await;
    let (job, track) = f.tracking().await;
    assert!(f.native.stop(LEASE, "target_lost"));
    let stopped = f.wait(&job, "interrupted").await;
    assert!(track.reply.is_canceled());
    f.reload().await;
    let (pending, candidate) = f
        .candidate(json!({"operation":"resume","jobID":job}), f.context(OWNER))
        .await;
    assert!(f.native.reject(&candidate));
    rejected(within(pending).await.unwrap());
    assert_eq!(f.status(&job).await["stage"], "interrupted");
    assert_eq!(
        f.chrome.trace.lock().unwrap().calls,
        ["prepare", "stage", "submit", "track"]
    );
    for response in [
        json!({"state":"failed","code":"account"}),
        json!({"state":"ready","account":OTHER_ACCOUNT,"project":PROJECT}),
    ] {
        f.reload().await;
        let (pending, prepare) = f.resume_prepare(&job).await;
        prepare.answer(response);
        rejected(within(pending).await.unwrap());
        let current = f.status(&job).await;
        assert_eq!(current["stage"], "interrupted");
        assert_eq!(current["estimatedCredits"], stopped["estimatedCredits"]);
        assert_eq!(current["remoteMayContinue"], true);
        assert!(current.get("original").is_none() && current.get("confirmedCredits").is_none());
        assert_eq!(f.count("track"), 1);
    }
    f.reload().await;
    f.resume(&job).await;
    let track = f.step("track").await;
    track.check(&job, "track", json!({"item":ITEM}));
    track.answer(json!({"state":"failed","code":"generation"}));
    f.wait(&job, "failed").await;
    assert_eq!(
        f.chrome.trace.lock().unwrap().calls,
        [
            "prepare", "stage", "submit", "track", "prepare", "prepare", "prepare", "track"
        ]
    );
    f.finish(4, 1).await;
}

async fn download(f: &Fixture, job: &str, track: Step) -> (Step, String) {
    download_item(f, job, track, ITEM).await
}

async fn download_item(f: &Fixture, job: &str, track: Step, item: &str) -> (Step, String) {
    track.answer(json!({"state":"complete","item":item,"credits":5}));
    let download = f.step("download").await;
    check_download(f, job, item, download).await
}

async fn check_download(f: &Fixture, job: &str, item: &str, download: Step) -> (Step, String) {
    let transfer = hex(&download.packet["transferID"], 32).to_owned();
    download.check(
        job,
        "download",
        json!({"item":item,"resolution":"360p","transferID":transfer}),
    );
    download.answer(json!({"state":"downloading"}));
    let status = f.step("downloadStatus").await;
    status.check(
        job,
        "downloadStatus",
        json!({"item":item,"transferID":transfer}),
    );
    (status, transfer)
}

#[compio::test]
async fn a_download_click_or_wrong_transfer_cannot_publish_media() {
    let f = Fixture::new().await;
    let (job, track) = f.tracking().await;
    let (status, transfer) = download(&f, &job, track).await;
    let downloading = f.status(&job).await;
    assert_eq!(downloading["stage"], "downloading");
    assert!(downloading.get("original").is_none() && downloading.get("poster").is_none());
    let wrong = if transfer.starts_with('a') {
        "b".repeat(32)
    } else {
        "a".repeat(32)
    };
    status.answer(json!({"state":"downloaded","transferID":wrong,"bytes":2048}));
    f.wait(&job, "failed").await;
    rejected(
        f.invoke(
            json!({"operation":"save","jobID":job,"savePath":COPY}),
            f.context(OWNER),
        )
        .await,
    );
    assert!(
        !exec::fs::try_exists(f.tool.paths.directory.join(COPY))
            .await
            .unwrap()
    );
    assert_eq!(f.count("download"), 1);
    assert_eq!(f.count("downloadStatus"), 1);
    f.finish(1, 1).await;
}

#[cfg(unix)]
async fn make_clip(root: &Path, operation: &str) -> Vec<u8> {
    use crate::platform::process;
    let (source, filename) = match operation {
        "generate" => ("testsrc2=size=640x360:rate=8:duration=3", "fixture.mp4"),
        "edit" => (
            "testsrc2=size=640x360:rate=8:duration=3,drawbox=x=80:y=60:w=200:h=120:color=blue:t=fill",
            "blue.mp4",
        ),
        "extend" => ("testsrc2=size=640x360:rate=8:duration=6", "longer.mp4"),
        _ => panic!("expected a video fixture operation"),
    };
    let program = exec::spawn_blocking(|| {
        [
            "/opt/homebrew/opt/ffmpeg/bin/ffmpeg",
            "/usr/local/opt/ffmpeg/bin/ffmpeg",
            "/usr/bin/ffmpeg",
            "/usr/local/bin/ffmpeg",
            "/opt/local/bin/ffmpeg",
        ]
        .into_iter()
        .find(|path| Path::new(path).is_file())
        .expect("local media test requires FFmpeg")
    })
    .await
    .unwrap();
    let mut command = process::Command::new(
        program,
        [
            "-nostdin",
            "-n",
            "-v",
            "error",
            "-filter_threads",
            "1",
            "-f",
            "lavfi",
            "-i",
            source,
            "-an",
            "-c:v",
            "mpeg4",
            "-threads:v",
            "1",
            "-movflags",
            "+faststart",
            "-f",
            "mp4",
            filename,
        ],
    );
    command.cwd = Some(root.to_owned());
    command.extend_env = false;
    command.stdin = process::Input::Ignore;
    command.timeout = LIMIT;
    let generated = process::run(
        command,
        process::RunOptions {
            max_output_bytes: Some(1024),
            max_error_bytes: Some(1024),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(generated.exit.reason, process::Termination::Exit);
    assert_eq!(generated.exit.code, Some(0));
    let clip = exec::fs::read(root.join(filename)).await.unwrap();
    assert!(!clip.is_empty());
    clip
}

#[cfg(unix)]
async fn import_clip(
    f: &Fixture,
    job: &str,
    status: Step,
    transfer: &str,
    bytes: &[u8],
    duration_ms: u64,
) -> Value {
    let path = f
        .tool
        .downloads
        .join("YCoding")
        .join(format!("{transfer}.mp4"));
    assert!(!exec::fs::try_exists(&path).await.unwrap());
    exec::fs::write(path, bytes).await.unwrap();
    status.answer(json!({"state":"downloaded","bytes":bytes.len(),"transferID":transfer}));
    let result = f.wait(job, "completed").await;
    assert_eq!(result["estimatedCredits"], 7);
    assert_eq!(result["confirmedCredits"], 5);
    assert_eq!(
        result["original"],
        json!({
            "artifactID":format!("video:{job}:original"),"mime":"video/mp4","bytes":bytes.len(),
            "width":640,"height":360,"durationMs":duration_ms,"audio":false,
            "digest":crate::cca::encoding::hex(&openssl::sha::sha256(bytes))
        })
    );
    assert_eq!(
        result["poster"]["artifactID"],
        format!("video:{job}:poster")
    );
    assert_eq!(result["poster"]["mime"], "image/jpeg");
    result
}

#[cfg(unix)]
#[compio::test]
#[ignore = "local media integration requires trusted FFmpeg and ffprobe; run with --ignored"]
async fn edit_and_extend_select_the_same_prior_item_and_preserve_three_independent_versions() {
    let mut f = Fixture::new().await;
    let original = make_clip(&f.root, "generate").await;
    let edit = make_clip(&f.root, "edit").await;
    let extend = make_clip(&f.root, "extend").await;
    let (parent, track) = f.tracking().await;
    let (status, transfer) = download(&f, &parent, track).await;
    let prior = import_clip(&f, &parent, status, &transfer, &original, 3000).await;
    assert!(prior.get("parentJobID").is_none());
    let mut versions = vec![prior.clone()];
    for (operation, item, proof, bytes, duration_ms) in [
        ("edit", EDIT_ITEM, EDIT_PROOF, &edit, 3000),
        ("extend", EXTEND_ITEM, EXTEND_PROOF, &extend, 6000),
    ] {
        f.reload().await;
        let request = revision(operation, json!({"role":"source","jobID":parent}));
        let mut grants = f.native.subscribe().unwrap();
        rejected(f.invoke(request.clone(), f.context(OTHER)).await);
        assert!(grants.try_recv().is_err());
        let prompt = request["prompt"].as_str().unwrap().to_owned();
        let pending = f.grant(request, f.context(OWNER)).await;
        let prepare = f.step("prepare").await;
        let child = prepare.packet["jobID"].as_str().unwrap().to_owned();
        hex(&json!(child.strip_prefix("vid_").unwrap()), 32);
        assert!(versions.iter().all(|version| version["jobID"] != child));
        prepare.check(
            &child,
            "prepare",
            json!({"settings":settings(operation),"account":ACCOUNT,"project":PROJECT}),
        );
        prepare.answer(ready(operation));
        let accepted = within(pending).await.unwrap().unwrap();
        assert_eq!(accepted["jobID"], child);
        assert_eq!(accepted["operation"], operation);
        assert_eq!(accepted["parentJobID"], parent);
        assert_eq!(accepted["estimatedCredits"], 7);
        let select = f.step("select").await;
        let source = json!({"role":"source","index":0,"item":ITEM});
        select.check(&child, "select", source.clone());
        select.answer(json!({"state":"selected","index":0,"item":ITEM}));
        let submit = f
            .stage_and_submit(
                &child,
                operation,
                json!([source]),
                &prompt,
                proof,
                versions.len() + 1,
            )
            .await;
        submit.answer(json!({"state":"submitted","item":item}));
        let track = f.step("track").await;
        track.check(&child, "track", json!({"item":item}));
        let (status, transfer) = download_item(&f, &child, track, item).await;
        let result = import_clip(&f, &child, status, &transfer, bytes, duration_ms).await;
        assert_eq!(result["parentJobID"], parent);
        assert_eq!(result["operation"], operation);
        assert_eq!(result["duration"], 3);
        assert!(
            versions
                .iter()
                .all(|v| v["original"]["digest"] != result["original"]["digest"])
        );
        versions.push(result);
    }
    f.reload().await;
    for version in versions {
        let job = version["jobID"].as_str().unwrap();
        assert_eq!(f.status(job).await, version);
    }
    let saved = f
        .invoke(
            json!({"operation":"save","jobID":parent,"savePath":COPY}),
            f.context(OWNER),
        )
        .await
        .unwrap();
    assert_eq!(saved["export"], "saved");
    assert_eq!(saved["original"], prior["original"]);
    assert!(
        exec::fs::read(f.tool.paths.directory.join(COPY))
            .await
            .unwrap()
            == original
    );
    assert_eq!(
        f.chrome.trace.lock().unwrap().calls,
        [
            "prepare",
            "stage",
            "submit",
            "track",
            "download",
            "downloadStatus",
            "prepare",
            "select",
            "stage",
            "submit",
            "track",
            "download",
            "downloadStatus",
            "prepare",
            "select",
            "stage",
            "submit",
            "track",
            "download",
            "downloadStatus",
        ]
    );
    f.finish(3, 3).await;
}

#[cfg(unix)]
#[compio::test]
#[ignore = "local media integration requires trusted FFmpeg and ffprobe; run with --ignored"]
async fn export_conflict_after_acceptance_retries_only_the_copy_and_preserves_both_files() {
    let mut f = Fixture::new().await;
    let bytes = make_clip(&f.root, "generate").await;
    let mut request = generate();
    request["savePath"] = json!(COPY);
    let (job, track) = f.tracking_request(request).await;
    let destination = f.tool.paths.directory.join(COPY);
    assert!(!exec::fs::try_exists(&destination).await.unwrap());
    let competing = b"an independent file owned by the user";
    exec::fs::write(&destination, competing).await.unwrap();
    let (status, transfer) = download(&f, &job, track).await;
    let receipt = import_clip(&f, &job, status, &transfer, &bytes, 3000).await;
    assert_eq!(receipt["export"], "failed");
    assert_eq!(exec::fs::read(&destination).await.unwrap(), competing);
    f.reload().await;
    let mut grants = f.native.subscribe().unwrap();
    assert_eq!(f.status(&job).await, receipt);
    let retry = f
        .invoke(
            json!({"operation":"save","jobID":job,"savePath":RETRY}),
            f.context(OWNER),
        )
        .await
        .unwrap();
    assert_eq!(retry["stage"], "completed");
    assert_eq!(retry["export"], "saved");
    assert_eq!(retry["jobID"], job);
    for field in ["original", "poster", "estimatedCredits", "confirmedCredits"] {
        assert_eq!(retry[field], receipt[field], "retry changed {field}");
    }
    assert_eq!(exec::fs::read(&destination).await.unwrap(), competing);
    assert!(
        exec::fs::read(f.tool.paths.directory.join(RETRY))
            .await
            .unwrap()
            == bytes
    );
    assert_eq!(f.status(&job).await["original"], receipt["original"]);
    assert!(grants.try_recv().is_err());
    assert!(f.tool.jobs.list().is_empty());
    assert_eq!(
        f.chrome.trace.lock().unwrap().calls,
        [
            "prepare",
            "stage",
            "submit",
            "track",
            "download",
            "downloadStatus"
        ]
    );
    f.finish(1, 1).await;
}

#[compio::test]
async fn renewing_a_completed_item_without_credits_tracks_before_download() {
    let mut f = Fixture::new().await;
    let (job, track) = f.tracking().await;
    track.answer(json!({"state":"complete","item":ITEM}));
    let download = f.step("download").await;
    let (status, old) = check_download(&f, &job, ITEM, download).await;
    assert!(f.native.stop(LEASE, "target_lost"));
    let interrupted = f.wait(&job, "interrupted").await;
    assert!(interrupted.get("confirmedCredits").is_none());
    assert_ne!(interrupted["remoteMayContinue"], true);
    assert!(status.reply.send(json!({"state":"downloading"})).is_err());
    f.reload().await;
    f.resume(&job).await;
    let fresh = f.step("track").await;
    fresh.check(&job, "track", json!({"item":ITEM}));
    fresh.answer(json!({"state":"complete","item":ITEM}));
    let next = f.step("download").await;
    assert_ne!(next.packet["transferID"], old);
    next.answer(json!({"state":"failed","code":"unsupported"}));
    let failed = f.wait(&job, "failed").await;
    assert!(failed.get("confirmedCredits").is_none());
    f.finish(2, 1).await;
}

#[cfg(unix)]
#[compio::test]
#[ignore = "local media integration requires trusted FFmpeg and ffprobe; run with --ignored"]
async fn interrupted_download_renews_the_transfer_for_the_original_item_without_regeneration() {
    let mut f = Fixture::new().await;
    let bytes = make_clip(&f.root, "generate").await;
    let (job, track) = f.tracking().await;
    let (in_flight, old) = download(&f, &job, track).await;
    let partial = f.tool.downloads.join("YCoding").join(format!("{old}.mp4"));
    exec::fs::write(&partial, &bytes[..bytes.len() / 2])
        .await
        .unwrap();
    assert!(f.native.stop(LEASE, "target_lost"));
    let interrupted = f.wait(&job, "interrupted").await;
    assert_eq!(interrupted["confirmedCredits"], 5);
    assert_ne!(interrupted["remoteMayContinue"], true);
    assert!(
        in_flight
            .reply
            .send(json!({"state":"downloaded","transferID":old,"bytes":bytes.len()}))
            .is_err()
    );
    f.reload().await;
    assert_eq!(f.status(&job).await, interrupted);
    rejected(
        f.invoke(
            json!({"operation":"save","jobID":job,"savePath":COPY}),
            f.context(OWNER),
        )
        .await,
    );
    assert!(
        !exec::fs::try_exists(f.tool.paths.directory.join(COPY))
            .await
            .unwrap()
    );
    f.resume(&job).await;
    let next = f.step("track").await;
    next.check(&job, "track", json!({"item":ITEM}));
    next.answer(json!({"state":"complete","item":ITEM}));
    let (status, fresh) = check_download(&f, &job, ITEM, f.step("download").await).await;
    assert_eq!(f.status(&job).await["confirmedCredits"], 5);
    assert_ne!(fresh, old);
    let completed = import_clip(&f, &job, status, &fresh, &bytes, 3000).await;
    assert_eq!(completed["jobID"], job);
    assert!(completed["revision"].as_u64().unwrap() > interrupted["revision"].as_u64().unwrap());
    assert!(exec::fs::read(partial).await.unwrap() == bytes[..bytes.len() / 2]);
    let calls = vec![
        "prepare",
        "stage",
        "submit",
        "track",
        "download",
        "downloadStatus",
        "prepare",
        "track",
        "download",
        "downloadStatus",
    ];
    assert_eq!(f.chrome.trace.lock().unwrap().calls, calls);
    f.attempt(Some("completed")).await;
    f.finish(2, 1).await;
}

#[cfg(unix)]
#[compio::test]
#[ignore = "local media integration requires trusted FFmpeg and ffprobe; run with --ignored"]
async fn completed_video_reopens_and_exports_only_the_verified_original_without_regeneration() {
    use std::os::unix::fs::MetadataExt;
    let mut f = Fixture::new().await;
    let bytes = make_clip(&f.root, "generate").await;
    let (job, track) = f.tracking().await;
    let (status, transfer) = download(&f, &job, track).await;
    let folder = f.tool.downloads.join("YCoding");
    exec::fs::write(folder.join(format!("{transfer}.mp4")), &bytes)
        .await
        .unwrap();
    let unrelated = folder.join("unrelated.mp4");
    exec::fs::write(&unrelated, b"not this job").await.unwrap();
    status.answer(json!({"state":"downloaded","bytes":bytes.len(),"transferID":transfer}));
    let completed = f.wait(&job, "completed").await;
    assert_eq!(completed["estimatedCredits"], 7);
    assert_eq!(completed["confirmedCredits"], 5);
    assert_eq!(
        completed["original"],
        json!({
            "artifactID":format!("video:{job}:original"),"mime":"video/mp4","bytes":bytes.len(),
            "width":640,"height":360,"durationMs":3000,"audio":false,
            "digest":crate::cca::encoding::hex(&openssl::sha::sha256(&bytes))
        })
    );
    assert_eq!(
        completed["poster"]["artifactID"],
        format!("video:{job}:poster")
    );
    assert_eq!(completed["poster"]["mime"], "image/jpeg");
    assert_eq!(exec::fs::read(unrelated).await.unwrap(), b"not this job");
    f.reload().await;
    assert_eq!(f.status(&job).await, completed);
    let save = json!({"operation":"save","jobID":job,"savePath":COPY});
    let destination = f.tool.paths.directory.join(COPY);
    rejected(f.invoke(save.clone(), f.context(OTHER)).await);
    assert!(!exec::fs::try_exists(&destination).await.unwrap());
    let saved = f.invoke(save.clone(), f.context(OWNER)).await.unwrap();
    assert_eq!(saved["jobID"], job);
    assert_eq!(saved["export"], "saved");
    assert_eq!(saved["original"], completed["original"]);
    assert!(
        exec::fs::read(&destination).await.unwrap() == bytes,
        "export changed original bytes"
    );
    let before = exec::fs::metadata(&destination).await.unwrap();
    assert_eq!(
        f.invoke(save.clone(), f.context(OWNER)).await.unwrap()["export"],
        "saved"
    );
    let after = exec::fs::metadata(&destination).await.unwrap();
    assert_eq!(
        (before.ino(), before.modified().unwrap()),
        (after.ino(), after.modified().unwrap())
    );
    f.deny("edit", COPY);
    rejected(f.invoke(save, f.context(OWNER)).await);
    assert!(exec::fs::read(&destination).await.unwrap() == bytes);
    assert_eq!(f.status(&job).await["original"], completed["original"]);
    assert_eq!(
        f.chrome.trace.lock().unwrap().calls,
        [
            "prepare",
            "stage",
            "submit",
            "track",
            "download",
            "downloadStatus"
        ]
    );
    f.finish(1, 1).await;
}
