mod support;

use prost::{Message, Name};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::{Arc, Mutex},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use support::{operation, services, session_scope, text, units, world};
use ycoding_core::{
    platform::{filesystem, git, project_copy, pty, shell},
    resources::config::{Configuration, LoadOptions, Roots},
    session::{revert::Snapshots, snapshot::GitSnapshots},
    ycoding_schema::session,
};
use ycoding_protocol::{decode_strict, v5};
use ycoding_runtime::{
    Dispatcher, Environment, LocalAuth, PlatformServices, Settled, Subscriptions,
    connector::{Credential, Enrolled, Peer},
    standard,
};

async fn bounded<F: std::future::Future>(future: F) -> F::Output {
    ycoding_core::exec::timeout(Duration::from_secs(120), future)
        .await
        .expect("test exceeded its time bound")
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64
}

fn git(directory: &Path, args: &[&str]) {
    let output = Command::new("git")
        .args([
            "-c",
            "core.fsmonitor=false",
            "-c",
            "user.email=test@ycoding.test",
            "-c",
            "user.name=Test",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .current_dir(directory)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

async fn platform(root: &Path, directory: &Path) -> Arc<PlatformServices> {
    let home = root.join("home");
    fs::create_dir_all(&home).unwrap();
    let roots = Roots::development(root).unwrap();
    let config = Arc::new(
        Configuration::load(LoadOptions {
            directory: directory.to_path_buf(),
            roots: roots.clone(),
            project: false,
            file: None,
            content: Some("{\"shell\":\"/bin/sh\"}".into()),
            env: Default::default(),
        })
        .unwrap(),
    );
    let git = Arc::new(git::Service::new(16 * 1024 * 1024));
    Arc::new(PlatformServices {
        shell: Arc::new(
            shell::Shell::new(
                &roots,
                directory.to_path_buf(),
                "prj_remote",
                world().store.clone(),
            )
            .await
            .unwrap(),
        ),
        pty: Arc::new(pty::Pty::new(directory.to_path_buf())),
        tickets: Arc::new(Mutex::new(pty::ticket::Tickets::default())),
        config,
        filesystem: Arc::new(filesystem::Location::new(directory).unwrap()),
        search: Arc::new(
            filesystem::search::Service::new(directory, filesystem::search::Backend::Fff).unwrap(),
        ),
        git: git.clone(),
        copies: Arc::new(
            project_copy::Copies::new(directory, git, world().store.clone(), Arc::new(|_| Ok(())))
                .unwrap(),
        ),
    })
}

fn environment(platform: Option<Arc<PlatformServices>>) -> Arc<Environment> {
    let mut services = services(LocalAuth::disabled(), true);
    if let Some(platform) = platform {
        services.core.as_mut().unwrap().platform = Some(Arc::new(move |_| Ok(platform.clone())));
    }
    Arc::new(Environment {
        services,
        urls: Vec::new(),
        subscriptions: Subscriptions::default(),
        uploads: Default::default(),
    })
}

fn peer(expires_at: i64, authenticated_at: i64) -> Peer {
    Peer::authenticate(
        &Enrolled::new("https://relay.invalid", "device-a".into()).unwrap(),
        &Credential::new(
            "stand-in-token".into(),
            expires_at,
            "https://relay.invalid".into(),
            "device-a".into(),
        ),
        authenticated_at,
    )
    .unwrap()
}

fn owner() -> Peer {
    peer(now() + 600_000, now())
}

struct Remote {
    dispatcher: Dispatcher,
    peer: Peer,
    platform: Option<Arc<PlatformServices>>,
}

impl Remote {
    fn new(peer: Peer) -> Self {
        Self {
            dispatcher: standard().unwrap(),
            peer,
            platform: None,
        }
    }

    async fn of(project: &Project) -> Self {
        Self {
            platform: Some(platform(&project.root, &project.repository).await),
            ..Self::new(owner())
        }
    }

    async fn call<T: Message + Name + Default>(
        &self,
        name: &str,
        scope: v5::Scope,
        payload: Vec<u8>,
    ) -> Result<T, v5::TypedPayload> {
        let settled = self
            .dispatcher
            .invoke_remote(
                environment(self.platform.clone()),
                "remote-test".into(),
                &self.peer,
                v5::Request {
                    request_id: "request-a".into(),
                    operation_id: operation(name).operation_id,
                    scope,
                    payload,
                },
            )
            .await;
        let Some(Settled::Result(result)) = settled else {
            panic!("{name} must settle inline");
        };
        match result.outcome.expect("settled outcome") {
            v5::result::Outcome::Success(payload) => {
                assert_eq!(payload.type_name, T::full_name());
                Ok(decode_strict(&payload.payload).unwrap())
            }
            v5::result::Outcome::Error(error) => Err(error),
            v5::result::Outcome::AssetMetadata(_) => panic!("{name} settled with asset metadata"),
        }
    }
}

fn refused<E: Message + Name + Default>(error: v5::TypedPayload) -> E {
    assert_eq!(error.type_name, E::full_name());
    decode_strict(&error.payload).unwrap()
}

fn diff(mode: v5::VcsMode, directory: Option<&str>) -> Vec<u8> {
    v5::VcsDiffRequest {
        query: v5::VcsDiffRequestQuery {
            location: directory.map(|directory| v5::VcsDiffRequestQueryLocation {
                directory: Some(text(directory)),
                workspace: None,
            }),
            mode: mode as i32,
            context: Some(3),
        },
    }
    .encode_to_vec()
}

fn branch() -> Vec<u8> {
    v5::VcsBranchRequest {
        query: v5::LocationQuery::default(),
    }
    .encode_to_vec()
}

fn stage(session: &str, message: &str, staged: Option<&str>) -> Vec<u8> {
    v5::SessionRevertStageRequest {
        params: v5::SessionRevertStageRequestParams {
            session_id: text(session),
        },
        payload: v5::SessionRevertStageRequestPayload {
            message_id: text(message),
            files: Some(true),
            staged: staged.map(text),
        },
    }
    .encode_to_vec()
}

fn clear(session: &str, staged: &str) -> Vec<u8> {
    v5::SessionRevertClearRequest {
        params: v5::SessionRevertClearRequestParams {
            session_id: text(session),
        },
        payload: Some(v5::SessionRevertClearRequestPayload {
            staged: Some(text(staged)),
        }),
    }
    .encode_to_vec()
}

struct Project {
    root: PathBuf,
    repository: PathBuf,
    session: String,
    boundary: String,
}

impl Project {
    fn read(&self) -> String {
        fs::read_to_string(self.repository.join("a.txt")).unwrap()
    }
}

async fn project(name: &str) -> Project {
    let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("remote-restore-{name}-{}", std::process::id()));
    let repository = root.join("project");
    fs::create_dir_all(&repository).unwrap();
    let repository = fs::canonicalize(repository).unwrap();
    git(&repository, &["init", "-q", "-b", "main"]);
    fs::write(repository.join("a.txt"), "one\n").unwrap();
    git(&repository, &["add", "."]);
    git(&repository, &["commit", "-q", "-m", "initial"]);
    let session = format!("ses_remote_restore_{name}");
    let id = format!("prj_remote_restore_{name}");
    let path = repository.to_str().unwrap();
    support::insert_project(&id, path).await;
    support::insert_session_of(&id, &session, path, None).await;
    let before = GitSnapshots::new(
        Arc::new(git::Service::new(16 * 1024 * 1024)),
        support::snapshot_data(),
        id.clone(),
        repository.clone(),
        repository.clone(),
        true,
    )
    .capture()
    .expect("the project is snapshotted before the agent edits it");
    fs::write(repository.join("a.txt"), "two\n").unwrap();
    let boundary = format!("msg_{name}_prompt");
    support::insert_message(
        &session,
        &boundary,
        "user",
        1,
        r#"{"time":{"created":1},"text":"Change the file"}"#,
    )
    .await;
    support::insert_message(
        &session,
        &format!("msg_{name}_reply"),
        "assistant",
        2,
        &format!(
            r#"{{"time":{{"created":2}},"agent":"build","model":{{"providerID":"local","id":"test"}},"content":[],"snapshot":{{"start":"{}","files":["a.txt"]}}}}"#,
            before.as_lossless().to_utf8().unwrap()
        ),
    )
    .await;
    Project {
        root,
        repository,
        session,
        boundary,
    }
}

#[compio::test]
async fn a_remote_owner_reads_working_and_branch_diffs_of_the_sessions_own_folder() {
    bounded(async {
        let project = project("diffs").await;
        git(&project.repository, &["checkout", "-q", "-b", "feature"]);
        fs::write(project.repository.join("b.txt"), "branch\n").unwrap();
        git(&project.repository, &["add", "b.txt"]);
        git(&project.repository, &["commit", "-q", "-m", "feature"]);
        let remote = Remote::of(&project).await;
        let scope = session_scope(&project.session);
        let names = |result: v5::VcsDiffResult| {
            result
                .data
                .items
                .iter()
                .map(|item| units(&item.file))
                .collect::<Vec<_>>()
        };

        let working: v5::VcsDiffResult = remote
            .call("vcs.diff", scope.clone(), diff(v5::VcsMode::Working, None))
            .await
            .unwrap();
        assert_eq!(names(working), ["a.txt"]);
        let against_main: v5::VcsDiffResult = remote
            .call("vcs.diff", scope.clone(), diff(v5::VcsMode::Branch, None))
            .await
            .unwrap();
        assert_eq!(names(against_main), ["a.txt", "b.txt"]);
        let heads: v5::VcsBranchResult = remote.call("vcs.branch", scope, branch()).await.unwrap();
        assert_eq!(units(&heads.data.current.unwrap()), "feature");
        assert_eq!(units(&heads.data.default.unwrap()), "main");
        fs::remove_dir_all(&project.root).unwrap();
    })
    .await;
}

#[compio::test]
async fn a_remote_diff_cannot_name_a_location_or_use_a_location_scope() {
    bounded(async {
        let project = project("placement").await;
        let remote = Remote::of(&project).await;
        let directory = project.repository.to_str().unwrap();

        let named = remote
            .call::<v5::VcsDiffResult>(
                "vcs.diff",
                session_scope(&project.session),
                diff(v5::VcsMode::Working, Some(directory)),
            )
            .await
            .unwrap_err();
        refused::<v5::InvalidRequestError>(named);
        let located = remote
            .call::<v5::VcsDiffResult>(
                "vcs.diff",
                v5::Scope {
                    target: Some(v5::scope::Target::Location(text(directory))),
                },
                diff(v5::VcsMode::Working, None),
            )
            .await
            .unwrap_err();
        refused::<v5::InvalidRequestError>(located);
        let unknown = remote
            .call::<v5::VcsDiffResult>(
                "vcs.diff",
                session_scope("ses_remote_restore_absent"),
                diff(v5::VcsMode::Working, None),
            )
            .await
            .unwrap_err();
        refused::<v5::InvalidRequestError>(unknown);
        fs::remove_dir_all(&project.root).unwrap();
    })
    .await;
}

#[compio::test]
async fn another_device_or_an_expired_credential_neither_reads_nor_restores() {
    bounded(async {
        let project = project("foreign").await;
        assert!(
            Peer::authenticate(
                &Enrolled::new("https://relay.invalid", "device-a".into()).unwrap(),
                &Credential::new(
                    "stand-in-token".into(),
                    now() + 600_000,
                    "https://relay.invalid".into(),
                    "device-b".into(),
                ),
                now(),
            )
            .is_err()
        );
        let remote = Remote::new(peer(1, 0));
        let scope = session_scope(&project.session);

        for (name, payload) in [
            ("vcs.diff", diff(v5::VcsMode::Working, None)),
            ("vcs.branch", branch()),
            (
                "session.revert.stage",
                stage(&project.session, &project.boundary, Some("")),
            ),
            (
                "session.revert.clear",
                clear(&project.session, &project.boundary),
            ),
        ] {
            let error = remote
                .call::<v5::VcsDiffResult>(name, scope.clone(), payload)
                .await
                .unwrap_err();
            refused::<v5::UnauthorizedError>(error);
        }
        assert_eq!(project.read(), "two\n");
        fs::remove_dir_all(&project.root).unwrap();
    })
    .await;
}

#[compio::test]
async fn remote_restore_and_redo_are_bound_to_the_checked_boundary() {
    bounded(async {
        let project = project("boundary").await;
        let remote = Remote::new(owner());
        let scope = session_scope(&project.session);
        let restore = |staged: &str| stage(&project.session, &project.boundary, Some(staged));

        let missing = remote
            .call::<v5::SessionRevertStageResult>(
                "session.revert.stage",
                scope.clone(),
                stage(&project.session, "msg_boundary_absent", Some("")),
            )
            .await
            .unwrap_err();
        refused::<v5::MessageNotFoundError>(missing);
        assert_eq!(project.read(), "two\n");

        let restored: v5::SessionRevertStageResult = remote
            .call("session.revert.stage", scope.clone(), restore(""))
            .await
            .unwrap();
        assert_eq!(units(&restored.data.message_id), project.boundary);
        assert_eq!(restored.data.files.expect("restored files").items.len(), 1);
        assert_eq!(project.read(), "one\n");

        let repeated = remote
            .call::<v5::SessionRevertStageResult>(
                "session.revert.stage",
                scope.clone(),
                restore(""),
            )
            .await
            .unwrap_err();
        refused::<v5::ConflictError>(repeated);
        let _: v5::SessionRevertStageResult = remote
            .call(
                "session.revert.stage",
                scope.clone(),
                restore(&project.boundary),
            )
            .await
            .unwrap();
        assert_eq!(project.read(), "one\n");

        let stale = remote
            .call::<v5::SessionRevertClearResult>(
                "session.revert.clear",
                scope.clone(),
                clear(&project.session, "msg_boundary_other"),
            )
            .await
            .unwrap_err();
        refused::<v5::ConflictError>(stale);
        assert_eq!(project.read(), "one\n");

        let _: v5::SessionRevertClearResult = remote
            .call(
                "session.revert.clear",
                scope.clone(),
                clear(&project.session, &project.boundary),
            )
            .await
            .unwrap();
        assert_eq!(project.read(), "two\n");

        fs::write(project.repository.join("a.txt"), "three\n").unwrap();
        let again = remote
            .call::<v5::SessionRevertClearResult>(
                "session.revert.clear",
                scope,
                clear(&project.session, &project.boundary),
            )
            .await
            .unwrap_err();
        refused::<v5::ConflictError>(again);
        assert_eq!(project.read(), "three\n");
        fs::remove_dir_all(&project.root).unwrap();
    })
    .await;
}

#[compio::test]
async fn a_busy_session_refuses_remote_restore_and_redo() {
    bounded(async {
        let project = project("busy").await;
        let remote = Remote::new(owner());
        let scope = session_scope(&project.session);
        let id = session::Id::new(project.session.as_str()).unwrap();
        let execution = world().core.execution;
        execution.request_resume(&id).await.unwrap();
        world().active_children.started(&id).await;

        let staged = remote
            .call::<v5::SessionRevertStageResult>(
                "session.revert.stage",
                scope.clone(),
                stage(&project.session, &project.boundary, Some("")),
            )
            .await
            .unwrap_err();
        refused::<v5::SessionBusyError>(staged);
        let cleared = remote
            .call::<v5::SessionRevertClearResult>(
                "session.revert.clear",
                scope,
                clear(&project.session, &project.boundary),
            )
            .await
            .unwrap_err();
        refused::<v5::SessionBusyError>(cleared);
        assert_eq!(project.read(), "two\n");

        execution
            .coordinator()
            .request_interrupt(
                &id,
                ycoding_core::session::run_coordinator::InterruptReason::User,
            )
            .unwrap();
        execution.await_idle(&id).await;
        fs::remove_dir_all(&project.root).unwrap();
    })
    .await;
}

#[compio::test]
async fn a_managed_subagent_refuses_remote_restore_and_redo() {
    bounded(async {
        let project = project("managed").await;
        let child = "ses_remote_restore_managed_child";
        support::insert_session_of(
            "prj_remote_restore_managed",
            child,
            project.repository.to_str().unwrap(),
            None,
        )
        .await;
        let parent = project.session.clone();
        world()
            .store
            .submit(move |tx| {
                let key = ycoding_core::ycoding_store::tuple_key(&[
                    ycoding_core::ycoding_store::KeyPart::String(&child.into()),
                ]);
                let mut row = tx
                    .get::<ycoding_core::ycoding_store::session::SessionTable>(&key)?
                    .unwrap();
                row.parent_id = Some(parent.as_str().into());
                ycoding_core::ycoding_store::session::SessionTable::put(tx, &row)?;
                Ok(())
            })
            .unwrap()
            .await
            .unwrap();
        let remote = Remote::new(owner());

        for (name, payload) in [
            (
                "session.revert.stage",
                stage(child, &project.boundary, Some("")),
            ),
            ("session.revert.clear", clear(child, &project.boundary)),
        ] {
            let error = remote
                .call::<v5::SessionRevertStageResult>(name, session_scope(child), payload)
                .await
                .unwrap_err();
            let error: v5::InvalidRequestError = refused(error);
            assert_eq!(units(&error.kind.unwrap()), "subagent_read_only");
        }
        assert_eq!(project.read(), "two\n");
        fs::remove_dir_all(&project.root).unwrap();
    })
    .await;
}
