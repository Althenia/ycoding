use super::{
    ImageGen,
    input::{Provider, Request, decode},
};
use crate::{
    platform::{self, filesystem::mutation, git},
    process::guardrails::{CustomLayer, Guardrails, Settings},
    resources::{
        attachment_store::{self, managed_uri},
        credential, model,
    },
    session::{self, store::Service},
    test_support,
    tools::{
        builtin::{filesystem::Paths, native},
        context::{Context, policy::LeafPolicy},
        policy::{Authority, Publisher, forms::Forms, permissions::Permissions},
        registry::Failure,
    },
};
use ::image::{
    ExtendedColorType, ImageEncoder,
    codecs::png::{CompressionType, FilterType, PngEncoder},
};
use serde_json::{Value, json};
use std::{
    fs,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::{Duration, UNIX_EPOCH},
};
use ycoding_ai::{image::Input, route::Executor};
use ycoding_schema::{
    DomainEncode, guardrail, permission,
    project_id::ProjectId,
    prompt::{FileAttachment, ManagedAttachmentContent},
    schema::Int,
};
use ycoding_store::{
    Store,
    session::{Message, MessageTable},
};

const USER: &[u8] = include_bytes!("../../../resources/image/noise.jpg");
const LOCAL: &[u8] = include_bytes!("../../../resources/image/small.png");

fn original(red: u8) -> Vec<u8> {
    let mut bytes = Vec::new();
    PngEncoder::new_with_quality(
        &mut bytes,
        CompressionType::Uncompressed,
        FilterType::NoFilter,
    )
    .write_image(&[red, 100, 80], 1, 1, ExtendedColorType::Rgb8)
    .unwrap();
    bytes
}

fn image_gen(
    paths: Arc<Paths>,
    files: Arc<mutation::Service>,
    sessions: Service,
    attachments: Arc<attachment_store::Store>,
    authority: Authority,
    publish: Publisher,
    guard_images: bool,
) -> ImageGen {
    let mut rules = vec![guardrail::Rule {
        id: "deny-image-export".into(),
        source: guardrail::RuleSource::Custom,
        decision: guardrail::RuleDecision::Deny,
        actions: vec!["file_mutation".into()],
        resources: vec!["*/guarded/*".into()],
        priority: Int::new(1).unwrap(),
        reason: "Guarded destination".into(),
    }];
    if guard_images {
        rules.push(guardrail::Rule {
            id: "deny-image-tool".into(),
            source: guardrail::RuleSource::Custom,
            decision: guardrail::RuleDecision::Deny,
            actions: vec!["image_gen".into()],
            resources: vec!["*".into()],
            priority: Int::new(1).unwrap(),
            reason: "Image operations blocked".into(),
        });
    }
    let policy = Arc::new(LeafPolicy {
        permissions: Permissions::new(
            authority.clone(),
            ProjectId::new("prj_one").unwrap(),
            publish.clone(),
        ),
        guardrails: Guardrails::new(
            authority.clone(),
            Settings {
                workdir: paths.directory.to_str().unwrap().into(),
                enabled: true,
                limits: Default::default(),
                custom: Arc::new(move || {
                    vec![CustomLayer {
                        rules: rules.clone(),
                        invalid_files: vec![],
                    }]
                }),
            },
            publish.clone(),
        ),
    });
    let mut executor = Executor::from_factory(|| panic!("unexpected image HTTP client"));
    executor.request_timeout = Some(Duration::ZERO);
    ImageGen {
        paths,
        files,
        policy,
        credentials: credential::Service::new(sessions.client.clone()),
        sessions,
        attachments,
        models: Arc::new(model::Resolver::new(Default::default())),
        auth: Default::default(),
        executor: Arc::new(executor),
        antigravity: Default::default(),
        forms: Forms::new(authority, publish),
    }
}

struct Fixture {
    tool: ImageGen,
    store: Store,
    root: PathBuf,
    rules: Arc<Mutex<permission::Ruleset>>,
}

impl Fixture {
    fn new() -> Self {
        Self::with_policy(Arc::new(|_| Ok(())), false)
    }

    fn with_policy(publish: Publisher, guard_images: bool) -> Self {
        let root = std::env::temp_dir().join(platform::identifier("image-files-").unwrap());
        fs::create_dir(&root).unwrap();
        let root =
            platform::filesystem::util::normalize_path(&fs::canonicalize(root).unwrap()).unwrap();
        let paths = Arc::new(Paths {
            directory: root.join("project"),
            data: root.join("data"),
            git: Arc::new(git::Service::new(1024 * 1024)),
        });
        fs::create_dir(&paths.directory).unwrap();
        let store = test_support::store();
        let rules = Arc::new(Mutex::new(vec![permission::Rule {
            action: "*".into(),
            resource: "*".into(),
            effect: permission::Effect("allow".into()),
        }]));
        let configured = rules.clone();
        let authority = Authority {
            store: store.client(),
            agents: Arc::new(move |_| Some(("build".into(), configured.lock().unwrap().clone()))),
        };
        let attachments = Arc::new(attachment_store::Store::new(paths.data.clone()).unwrap());
        let tool = image_gen(
            paths,
            Arc::default(),
            Service::new(store.client()),
            attachments,
            authority,
            publish,
            guard_images,
        );
        Self {
            tool,
            store,
            root,
            rules,
        }
    }

    fn deny(&self, action: &str, resource: &str) {
        self.rules.lock().unwrap().push(permission::Rule {
            action: action.into(),
            resource: resource.into(),
            effect: permission::Effect("deny".into()),
        });
    }

    fn path(&self, name: &str) -> PathBuf {
        self.tool.paths.directory.join(name)
    }

    async fn record(
        &self,
        seq: i64,
        bytes: &[u8],
        mime: &str,
        origin: Option<Provider>,
    ) -> ManagedAttachmentContent {
        let file = FileAttachment {
            content: self.tool.attachments.import(bytes).unwrap(),
            mime: mime.into(),
            name: Some("reference".into()),
            description: None,
            mention: None,
        };
        let descriptor = native::to_serde(&file.encode()).unwrap();
        let (kind, data) = match origin {
            None => (
                "user",
                json!({"time":{"created":1,"consumed":1}, "text":"Reference", "files":[descriptor]}),
            ),
            Some(provider) => (
                "assistant",
                json!({
                    "time":{"created":1}, "agent":"build", "model":{"providerID":"local","id":"fixture"},
                    "content":[{"type":"tool", "id":"create", "name":"image_gen", "executed":false,
                        "time":{"created":1,"ran":2,"completed":3},
                        "state":{"status":"completed", "input":{}, "content":[], "structured":{"image":{
                            "uri":managed_uri(&file.content), "file":descriptor, "provider":provider.as_str(),
                            "operation":"generate", "width":1, "height":1, "transparent":false
                        }}}
                    }]
                }),
            ),
        };
        let row = Message {
            id: format!("msg_file_{seq}").into(),
            session_id: "ses_one".into(),
            type_: kind.into(),
            seq,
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
        file.content
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.root).unwrap();
    }
}

fn context() -> Context {
    Context::new("ses_one", "build", "msg_files", "call_files").unwrap()
}

fn request(value: Value) -> Request {
    decode(&native::to_json(&value).unwrap()).unwrap()
}

fn local(path: &str) -> Request {
    request(
        json!({"operation":"edit", "prompt":"Tint orange", "references":[{"role":"target", "path":path}]}),
    )
}

fn managed(content: &ManagedAttachmentContent) -> Request {
    request(
        json!({"operation":"edit", "prompt":"Tint orange", "references":[{"role":"target", "attachmentURI":managed_uri(content)}]}),
    )
}

fn rejected<T>(result: Result<T, Failure>, case: &str) {
    let Err(Failure::Tool { message, .. }) = result else {
        panic!("{case}: expected a local tool failure");
    };
    assert!(!message.trim().is_empty(), "{case}");
    assert!(!message.contains("private-marker"), "{case}");
}

fn input(bytes: &[u8], mime: &str) -> Input {
    Input::Bytes {
        data: bytes.to_vec(),
        media_type: mime.into(),
    }
}

#[compio::test]
async fn sources_keep_original_bytes_and_one_origin_per_requested_position() {
    let f = Fixture::new();
    let empty = request(json!({"operation":"generate", "prompt":"A paper crane"}));
    assert_eq!(
        f.tool.sources(&context(), &empty).await.unwrap(),
        (vec![], vec![])
    );
    let user = f.record(1, USER, "image/jpeg", None).await;
    let png = original(42);
    let generated = f
        .record(2, &png, "image/png", Some(Provider::NanoBanana))
        .await;
    fs::write(f.path("pose.png"), LOCAL).unwrap();
    let edit = request(
        json!({"operation":"edit", "prompt":"Change its color", "references":[
            {"role":"reference", "attachmentURI":managed_uri(&user)},
            {"role":"target", "attachmentURI":managed_uri(&generated)},
            {"role":"reference", "path":"pose.png"},
            {"role":"reference", "attachmentURI":managed_uri(&user)}
        ]}),
    );
    let (images, origins) = f.tool.sources(&context(), &edit).await.unwrap();
    assert_eq!(
        images,
        [
            input(USER, "image/jpeg"),
            input(&png, "image/png"),
            input(LOCAL, "image/png"),
            input(USER, "image/jpeg")
        ]
    );
    assert_eq!(origins, [None, Some(Provider::NanoBanana), None, None]);
    assert_eq!(f.tool.attachments.read(&generated).unwrap(), png);
    assert_eq!(fs::read(f.path("pose.png")).unwrap(), LOCAL);
}

#[compio::test]
async fn ownership_is_checked_again_after_a_receipt_disappears_even_if_the_blob_remains() {
    let f = Fixture::new();
    let png = original(17);
    let generated = f
        .record(1, &png, "image/png", Some(Provider::GptImage))
        .await;
    let user = f.record(2, USER, "image/jpeg", None).await;
    let peer = Context::new("ses_two", "build", "msg_peer", "call_peer").unwrap();
    for content in [&generated, &user] {
        rejected(
            f.tool.sources(&peer, &managed(content)).await,
            "foreign Session",
        );
    }
    let edit = managed(&generated);
    assert_eq!(
        f.tool.sources(&context(), &edit).await.unwrap().1,
        [Some(Provider::GptImage)]
    );
    let deleted = f
        .store
        .submit(|tx| tx.delete::<MessageTable>(&session::key(&"msg_file_1".into())))
        .unwrap()
        .await
        .unwrap();
    assert!(deleted);
    assert_eq!(f.tool.attachments.read(&generated).unwrap(), png);
    rejected(
        f.tool.sources(&context(), &edit).await,
        "stale generated handle",
    );
    let reused = f.record(3, &png, "image/png", None).await;
    assert_eq!(reused, generated);
    assert_eq!(
        f.tool.sources(&context(), &edit).await.unwrap(),
        (vec![input(&png, "image/png")], vec![None])
    );
}

#[compio::test]
async fn a_missing_or_replaced_original_fails_until_the_exact_bytes_are_restored() {
    let f = Fixture::new();
    let png = original(20);
    let replacement = original(21);
    assert_eq!(png.len(), replacement.len());
    assert_ne!(png, replacement);
    let content = f
        .record(1, &png, "image/png", Some(Provider::GptImage))
        .await;
    let edit = managed(&content);
    let path = f.tool.attachments.absolute_path(&content).unwrap();
    fs::remove_file(&path).unwrap();
    rejected(f.tool.sources(&context(), &edit).await, "missing original");
    fs::write(&path, &replacement).unwrap();
    rejected(
        f.tool.sources(&context(), &edit).await,
        "same-length valid PNG with wrong digest",
    );
    assert_eq!(f.tool.attachments.import(&png).unwrap(), content);
    assert_eq!(
        f.tool.sources(&context(), &edit).await.unwrap(),
        (
            vec![input(&png, "image/png")],
            vec![Some(Provider::GptImage)]
        )
    );
}

#[compio::test]
async fn a_valid_digest_or_local_extension_is_not_proof_of_a_decodable_image() {
    let f = Fixture::new();
    let corrupt = b"\x89PNG\r\n\x1a\nprivate-marker";
    let broken = f.record(1, corrupt, "image/png", None).await;
    let mislabeled = f.record(2, USER, "image/png", None).await;
    for content in [&broken, &mislabeled] {
        rejected(
            f.tool.sources(&context(), &managed(content)).await,
            "unverified managed image",
        );
    }
    fs::write(f.path("broken.png"), corrupt).unwrap();
    rejected(
        f.tool.sources(&context(), &local("broken.png")).await,
        "corrupt local file",
    );
}

#[compio::test]
async fn read_permission_is_bound_to_the_resolved_location_file_and_is_rechecked() {
    let f = Fixture::new();
    fs::create_dir(f.path("assets")).unwrap();
    let path = f.path("assets/crane.png");
    fs::write(&path, LOCAL).unwrap();
    let request = local("assets/crane.png");
    assert_eq!(
        f.tool.sources(&context(), &request).await.unwrap(),
        (vec![input(LOCAL, "image/png")], vec![None])
    );
    f.deny("read", "assets/crane.png");
    for denied in [&request, &local(path.to_str().unwrap())] {
        rejected(f.tool.sources(&context(), denied).await, "denied read");
    }
    assert_eq!(fs::read(&path).unwrap(), LOCAL);
    for name in ["assets/missing.png", "assets"] {
        rejected(
            f.tool.sources(&context(), &local(name)).await,
            "missing or non-file source",
        );
    }
}

#[cfg(unix)]
#[compio::test]
async fn relative_symlink_escape_is_not_an_explicit_external_path() {
    let f = Fixture::new();
    let outside = f.root.join("outside");
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("source.png"), LOCAL).unwrap();
    std::os::unix::fs::symlink("../outside", f.path("linked")).unwrap();
    rejected(
        f.tool
            .sources(&context(), &local("linked/source.png"))
            .await,
        "escaped source",
    );
    rejected(
        f.tool
            .export(&context(), "linked/new/copy.png", LOCAL)
            .await,
        "escaped destination",
    );
    assert!(!outside.join("new").exists());
    assert_eq!(fs::read(outside.join("source.png")).unwrap(), LOCAL);
}

#[compio::test]
async fn explicit_external_paths_require_external_directory_for_both_read_and_save() {
    let f = Fixture::new();
    let outside = f.root.join("source.png");
    let destination = f.root.join("copy.png");
    fs::write(&outside, LOCAL).unwrap();
    let source = local(outside.to_str().unwrap());
    assert_eq!(
        f.tool.sources(&context(), &source).await.unwrap(),
        (vec![input(LOCAL, "image/png")], vec![None])
    );
    let allowed = f.root.join("allowed.png");
    f.tool
        .export(&context(), allowed.to_str().unwrap(), LOCAL)
        .await
        .unwrap();
    assert_eq!(fs::read(allowed).unwrap(), LOCAL);
    f.deny("external_directory", "*");
    rejected(f.tool.sources(&context(), &source).await, "external source");
    rejected(
        f.tool
            .export(&context(), destination.to_str().unwrap(), LOCAL)
            .await,
        "external destination",
    );
    assert!(!destination.exists());
    assert_eq!(fs::read(outside).unwrap(), LOCAL);
}

#[compio::test]
async fn competing_saves_preserve_the_only_successful_call_as_a_complete_file() {
    let f = Fixture::new();
    let name = "assets/output.png";
    let other = original(83);
    let first = context();
    let second = Context::new("ses_one", "build", "msg_files", "call_competing").unwrap();
    let (a, b) = futures_util::join!(
        f.tool.export(&first, name, LOCAL),
        f.tool.export(&second, name, &other),
    );
    let saved = match (a, b) {
        (Ok(()), Err(Failure::Tool { .. })) => LOCAL,
        (Err(Failure::Tool { .. }), Ok(())) => other.as_slice(),
        _ => panic!("exactly one different original may win the destination"),
    };
    assert_eq!(fs::read(f.path(name)).unwrap(), saved);
    assert_eq!(fs::read_dir(f.path("assets")).unwrap().count(), 1);
}

#[compio::test]
async fn save_repeats_are_no_ops_and_conflicts_do_not_overwrite() {
    let f = Fixture::new();
    let name = "assets/crane.png";
    let path = f.path(name);
    f.tool.export(&context(), name, LOCAL).await.unwrap();
    assert_eq!(fs::read(&path).unwrap(), LOCAL);
    fs::File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_modified(UNIX_EPOCH + Duration::from_secs(1_000_000_000))
        .unwrap();
    let before = fs::metadata(&path).unwrap();
    f.tool.export(&context(), name, LOCAL).await.unwrap();
    let check = || {
        let after = fs::metadata(&path).unwrap();
        assert_eq!(before.modified().unwrap(), after.modified().unwrap());
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            assert_eq!(before.ino(), after.ino());
        }
        assert_eq!(fs::read(&path).unwrap(), LOCAL);
        assert_eq!(fs::read_dir(f.path("assets")).unwrap().count(), 1);
    };
    check();
    rejected(
        f.tool.export(&context(), name, &original(12)).await,
        "conflicting copy",
    );
    check();
    f.deny("edit", name);
    rejected(
        f.tool.export(&context(), name, LOCAL).await,
        "previously allowed destination",
    );
    check();
}

#[compio::test]
async fn permission_and_guardrail_denials_leave_the_original_available_for_a_different_save() {
    let f = Fixture::new();
    let png = original(25);
    let content = f
        .record(1, &png, "image/png", Some(Provider::GptImage))
        .await;
    f.deny("edit", "denied/copy.png");
    for directory in ["denied", "guarded"] {
        let name = format!("{directory}/copy.png");
        rejected(f.tool.export(&context(), &name, &png).await, directory);
        assert!(!f.path(directory).exists());
        assert_eq!(f.tool.attachments.read(&content).unwrap(), png);
    }
    let save = request(
        json!({"operation":"save", "savePath":"allowed/copy.png", "references":[
            {"role":"target", "attachmentURI":managed_uri(&content)}
        ]}),
    );
    let (images, origins) = f.tool.sources(&context(), &save).await.unwrap();
    assert_eq!(origins, [Some(Provider::GptImage)]);
    let [Input::Bytes { data, .. }] = images.as_slice() else {
        panic!("expected one local original")
    };
    let path = save.save_path.as_deref().unwrap();
    f.tool.export(&context(), path, data).await.unwrap();
    assert_eq!(fs::read(f.path(path)).unwrap(), png);
    assert_eq!(f.tool.attachments.read(&content).unwrap(), png);
}

#[compio::test]
async fn cancelled_or_stale_calls_cannot_return_sources_or_create_a_destination() {
    let f = Fixture::new();
    let user = f.record(1, USER, "image/jpeg", None).await;
    fs::write(f.path("source.png"), LOCAL).unwrap();
    let cancelled = context();
    cancelled.cancellation.cancel();
    let mut stale = context();
    stale.current = Some(Arc::new(|| Box::pin(async { Err(Failure::Cancelled) })));
    for ctx in [cancelled, stale] {
        for request in [managed(&user), local("source.png")] {
            assert_eq!(
                f.tool.sources(&ctx, &request).await,
                Err(Failure::Cancelled)
            );
        }
        assert_eq!(
            f.tool.export(&ctx, "new/copy.png", LOCAL).await,
            Err(Failure::Cancelled)
        );
        assert!(!f.path("new").exists());
    }
    assert_eq!(f.tool.attachments.read(&user).unwrap(), USER);
    assert_eq!(fs::read(f.path("source.png")).unwrap(), LOCAL);
}

mod policy {
    use super::*;
    use crate::tools::{policy::Event, registry::Tool};
    use std::ops::Bound::Unbounded;
    use ycoding_ai::llm::ToolOutput;
    use ycoding_schema::{DomainDecode, llm::ToolContent, stringify_json, tool_invocation};
    use ycoding_store::{
        ReadStatement, TableSpec,
        resources::{RequestTable, Secret, SequenceTable},
        session::{SessionTable, attachment::ReferenceTable},
    };

    const COPY: &str = "copies/original.png";

    struct Bound {
        fixture: Fixture,
        reads: ReadStatement,
        events: Arc<Mutex<Vec<Event>>>,
    }

    impl Bound {
        async fn new(guard_images: bool) -> Self {
            let events = Arc::new(Mutex::new(Vec::new()));
            let published = events.clone();
            let mut fixture = Fixture::with_policy(
                Arc::new(move |event| {
                    let unexpected = matches!(
                        event.type_,
                        "form.created" | "permission.asked" | "guardrail.asked"
                    );
                    published.lock().unwrap().push(event);
                    if unexpected {
                        return Err("unexpected interactive request".into());
                    }
                    Ok(())
                }),
                guard_images,
            );
            let mut owner = test_support::record("ses_one");
            owner.directory = fixture.tool.paths.directory.to_str().unwrap().into();
            let mut elsewhere = test_support::record("ses_two");
            elsewhere.directory = fixture.root.to_str().unwrap().into();
            fixture
                .store
                .submit(move |tx| {
                    SessionTable::put(tx, &owner)?;
                    SessionTable::put(tx, &elsewhere)
                })
                .unwrap()
                .await
                .unwrap();
            let reads = fixture.store.read_statement(usize::MAX);
            fixture.tool.sessions = Service::new(reads.client().clone());
            assert_eq!(fixture.tool.permission(), Some("image_gen"));
            Self {
                fixture,
                reads,
                events,
            }
        }

        async fn eligible(guard_images: bool) -> Self {
            let mut bound = Self::new(guard_images).await;
            let tool = &mut bound.fixture.tool;
            let profile = Secret::new(
                native::to_json(&json!({
                    "type":"oauth", "methodID":"chatgpt-browser",
                    "access":"private-marker-access", "refresh":"private-marker-refresh",
                    "expires":9_000_000_000_000_i64, "metadata":{"accountID":"private-marker-account"}
                }))
                .unwrap(),
            )
            .unwrap();
            let info = tool
                .credentials
                .create(
                    "private-marker-id".into(),
                    "openai".into(),
                    None,
                    profile,
                    1,
                )
                .await
                .unwrap();
            assert_eq!(
                super::super::chatgpt::selected(&tool.credentials, &context().session_id, None),
                Some(info)
            );
            #[cfg(unix)]
            {
                let inert = bound.fixture.root.join("agy");
                fs::write(&inert, b"inert fixture, not an executable").unwrap();
                tool.antigravity = crate::tools::builtin::antigravity::CatalogSource::new(
                    Some(inert),
                    Some(bound.fixture.root.clone()),
                );
                assert!(tool.antigravity.permitted(&tool.models.catalog()));
                assert!(tool.antigravity.image_candidate().await);
            }
            bound
        }

        async fn settle(&self, value: Value, mut ctx: Context) -> Result<ToolOutput, Failure> {
            ctx.progress = Some(Arc::new(|_| panic!("unexpected provider progress")));
            let tool = &self.fixture.tool;
            let result = tool.settle(native::to_json(&value).unwrap(), ctx).await;
            assert!(tool.forms.list(None).is_empty());
            assert!(tool.policy.permissions.list().is_empty());
            assert!(tool.policy.guardrails.list_ordered().is_empty());
            let no_request = self
                .fixture
                .store
                .submit(|tx| {
                    Ok(tx.scan::<RequestTable>(Unbounded, Unbounded, 1)?.is_empty()
                        && tx
                            .get::<SequenceTable>(&session::key(
                                &"session_provider_request:ses_one".into(),
                            ))?
                            .is_none())
                })
                .unwrap()
                .await
                .unwrap();
            assert!(no_request, "a provider request was reserved or recorded");
            for event in self.events.lock().unwrap().iter() {
                assert_eq!(
                    event.type_, "guardrail.decided",
                    "unexpected interactive request"
                );
                assert!(!stringify_json(&event.data).contains("private-marker"));
                let decision = guardrail::DecidedData::decode(&event.data).unwrap();
                assert_ne!(decision.action.as_str(), Some("shell"));
                if result.is_err() {
                    assert_eq!(decision.action.as_str(), Some("image_gen"));
                }
            }
            if let Err(error) = &result {
                let details = format!("{error:?}");
                assert!(!details.contains("private-marker"));
                assert!(!details.contains("ycoding-attachment://"));
            }
            result
        }

        fn untouched(&self) {
            assert!(
                !self.reads.usage().tables.contains_key(ReferenceTable::NAME),
                "a denied call looked up a Session attachment"
            );
            assert!(!self.fixture.path("copies").exists());
        }

        async fn denied(&self, input: Value) -> String {
            let Err(Failure::Tool { message, .. }) = self.settle(input, context()).await else {
                panic!("expected a terminal image_gen policy failure");
            };
            self.untouched();
            assert!(!message.trim().is_empty());
            assert_ne!(message, "Image file access was denied");
            assert_ne!(
                message,
                "The requested image is unavailable in this Session"
            );
            assert!(!message.to_ascii_lowercase().contains("unavailable"));
            assert!(!message.contains("No eligible image subscription"));
            let category = message.to_ascii_lowercase();
            assert!(
                ["permission", "guardrail", "policy", "denied", "blocked"]
                    .iter()
                    .any(|word| category.contains(*word)),
                "expected a policy denial, not a source, account, or selection error"
            );
            message
        }
    }

    fn save(uri: &str) -> Value {
        json!({"operation":"save", "savePath":COPY, "references":[
            {"role":"target", "attachmentURI":uri}
        ]})
    }

    fn edit(target: Value) -> Value {
        json!({"operation":"edit", "prompt":"private-marker brief", "references":[target]})
    }

    async fn deny_before_sources(bound: &Bound, provider: Option<&str>) {
        let f = &bound.fixture;
        let source = f.record(1, USER, "image/jpeg", None).await;
        let uri = managed_uri(&source);
        fs::write(f.path("private-marker.png"), LOCAL).unwrap();
        f.deny("read", "private-marker.png");
        fs::write(f.path("review.png"), LOCAL).unwrap();
        f.rules.lock().unwrap().push(permission::Rule {
            action: "read".into(),
            resource: "review.png".into(),
            effect: permission::Effect("ask".into()),
        });
        let with_provider = |mut value: Value| {
            if let Some(name) = provider {
                value["provider"] = json!(name);
            }
            value
        };
        let control = bound
            .denied(with_provider(
                json!({"operation":"generate", "prompt":"Paper crane"}),
            ))
            .await;
        for target in [
            json!({"role":"target", "path":"missing.png"}),
            json!({"role":"target", "path":"private-marker.png"}),
            json!({"role":"target", "path":"review.png"}),
            json!({"role":"target", "attachmentURI":uri}),
        ] {
            let denied = bound.denied(with_provider(edit(target))).await;
            assert_eq!(
                denied, control,
                "source access took precedence over image_gen denial"
            );
        }
        assert_eq!(fs::read(f.path("private-marker.png")).unwrap(), LOCAL);
    }

    #[compio::test]
    async fn explicit_route_deny_precedes_missing_denied_or_managed_source_access() {
        for provider in ["gpt_image", "nano_banana"] {
            let bound = Bound::eligible(false).await;
            bound.fixture.deny("image_gen", provider);
            deny_before_sources(&bound, Some(provider)).await;
        }
    }

    #[compio::test]
    async fn separately_denied_auto_routes_never_offer_a_choice_or_inspect_sources() {
        let bound = Bound::eligible(false).await;
        bound.fixture.deny("image_gen", "gpt_image");
        bound.fixture.deny("image_gen", "nano_banana");
        deny_before_sources(&bound, None).await;
    }

    #[compio::test]
    async fn image_guardrail_denial_precedes_an_explicit_routes_source_reads() {
        let bound = Bound::eligible(true).await;
        deny_before_sources(&bound, Some("gpt_image")).await;
    }

    #[compio::test]
    async fn save_permission_deny_is_independent_of_whether_its_target_exists() {
        let bound = Bound::new(false).await;
        let f = &bound.fixture;
        let png = original(69);
        let content = f
            .record(1, &png, "image/png", Some(Provider::GptImage))
            .await;
        f.deny("image_gen", "save");
        let control = bound.denied(save(&managed_uri(&content))).await;
        let missing = format!("ycoding-attachment://sha256/{}", "f".repeat(64));
        assert_eq!(bound.denied(save(&missing)).await, control);
        assert_eq!(f.tool.attachments.read(&content).unwrap(), png);
    }

    #[compio::test]
    async fn image_guardrail_blocks_an_otherwise_allowed_save_before_retrieval() {
        let bound = Bound::new(true).await;
        let f = &bound.fixture;
        let png = original(70);
        let content = f
            .record(1, &png, "image/png", Some(Provider::GptImage))
            .await;
        let guard = bound.denied(save(&managed_uri(&content))).await;
        assert!(guard.to_ascii_lowercase().contains("guardrail"));
        assert_eq!(f.tool.attachments.read(&content).unwrap(), png);
    }

    #[compio::test]
    async fn cancelled_stale_or_unowned_calls_cannot_save_or_probe_an_original() {
        let bound = Bound::new(false).await;
        let f = &bound.fixture;
        let content = f.record(1, USER, "image/jpeg", None).await;
        let input = save(&managed_uri(&content));
        let cancelled = context();
        cancelled.cancellation.cancel();
        let mut stale = context();
        stale.current = Some(Arc::new(|| Box::pin(async { Err(Failure::Cancelled) })));
        let elsewhere = Context::new("ses_two", "build", "msg_files", "call_files").unwrap();
        for ctx in [cancelled, stale, elsewhere] {
            assert_eq!(
                bound.settle(input.clone(), ctx).await,
                Err(Failure::Cancelled)
            );
        }
        let mut external = context();
        external.source = tool_invocation::Source::External(tool_invocation::ExternalSource {
            invocation_id: external.invocation_id.clone(),
        });
        let mut unnamed = context();
        unnamed.invocation_id = "".into();
        for ctx in [external, unnamed] {
            rejected(
                bound.settle(input.clone(), ctx).await,
                "missing Session call identity",
            );
        }
        bound.untouched();
        assert_eq!(f.tool.attachments.read(&content).unwrap(), USER);
    }

    #[compio::test]
    async fn allowed_save_returns_only_the_export_receipt_without_a_subscription() {
        let bound = Bound::new(false).await;
        let f = &bound.fixture;
        let png = original(71);
        let content = f
            .record(1, &png, "image/png", Some(Provider::NanoBanana))
            .await;
        let input = save(&managed_uri(&content));
        let output = bound.settle(input, context()).await.unwrap();
        assert_eq!(
            native::to_serde(&output.structured).unwrap(),
            json!({"export":"saved"})
        );
        let [ToolContent::Text(text)] = output.content.as_slice() else {
            panic!("save must not return another image");
        };
        let message = text.text.as_str().unwrap();
        assert!(!message.trim().is_empty());
        assert!(!message.contains("base64"));
        assert!(!message.contains(&openssl::base64::encode_block(&png)));
        assert!(
            bound
                .reads
                .usage()
                .tables
                .contains_key(ReferenceTable::NAME)
        );
        assert_eq!(fs::read(f.path(COPY)).unwrap(), png);
        assert_eq!(f.tool.attachments.read(&content).unwrap(), png);
    }
}
