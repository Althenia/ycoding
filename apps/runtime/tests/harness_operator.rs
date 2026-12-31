use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};
use ycoding_runtime::launch::{HarnessOperation, LaunchError, Parsed, parse_launch};

mod refinement {
    use super::tree;
    use std::{
        fs,
        path::{Path, PathBuf},
        process::{Command, Output},
    };
    use ycoding_core::ycoding_schema::{JsonObject, JsonValue, parse_json};
    use ycoding_runtime::launch::{EXIT_FAILURE, EXIT_USAGE};

    const MANIFEST: &str = "apps/core/Cargo.toml";

    pub(super) struct Home(pub(super) PathBuf);

    impl Home {
        pub(super) fn new(name: &str) -> Self {
            let root = std::env::temp_dir().join(format!(
                "ycoding-refinement-{name}-{}-{}",
                std::process::id(),
                super::now_ms()
            ));
            fs::create_dir(&root).unwrap();
            fs::create_dir_all(root.join(".ycoding/config")).unwrap();
            fs::create_dir_all(root.join(".cache/rosetta")).unwrap();
            Self(root)
        }

        pub(super) fn settings(&self, text: &str) {
            fs::write(self.0.join(".ycoding/config/ycoding.jsonc"), text).unwrap();
        }

        pub(super) fn command(&self, args: &[&str]) -> Command {
            let root = Path::new(env!("CARGO_MANIFEST_DIR"))
                .ancestors()
                .nth(2)
                .unwrap();
            let mut command = Command::new(env!("CARGO_BIN_EXE_ycoding-runtime"));
            command
                .current_dir(root)
                .env_clear()
                .env("HOME", &self.0)
                .env("TMPDIR", &self.0)
                .env("PATH", std::env::var_os("PATH").unwrap())
                .env("YCODING_DISABLE_MODELS_FETCH", "1")
                .env("YCODING_CONFIG_PROJECT_DISABLE", "1")
                .env("GIT_OPTIONAL_LOCKS", "0")
                .args(["harness"])
                .args(args);
            command
        }

        pub(super) fn read_only(&self, command: &mut Command) -> Output {
            let state = || {
                tree(&self.0)
                    .into_iter()
                    .filter(|(path, _)| !path.starts_with(self.0.join(".cache/rosetta")))
                    .map(|(path, contents)| {
                        let permissions = path.symlink_metadata().unwrap().permissions();
                        (path, contents, permissions)
                    })
                    .collect::<Vec<_>>()
            };
            let before = state();
            let output = command.output().unwrap();
            assert_eq!(
                state(),
                before,
                "inspection or refused trial changed runtime files"
            );
            output
        }

        fn preview(&self, content: &str) -> JsonObject {
            let output = self.read_only(
                self.command(&["preview", MANIFEST])
                    .env("YCODING_CONFIG_CONTENT", content),
            );
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            assert!(output.stderr.is_empty());
            let body = String::from_utf8(output.stdout).unwrap();
            for private in [
                MANIFEST,
                "ycoding-core",
                "Package ",
                "htr_",
                "ses_",
                "heldOutAnswer",
            ] {
                assert!(!body.contains(private), "preview revealed {private}");
            }
            let JsonValue::Object(preview) = parse_json(&body).unwrap() else {
                panic!("missing preview")
            };
            assert_eq!(
                preview.get(&"kind".into()),
                Some(&JsonValue::String("preview".into()))
            );
            preview
        }
    }

    impl Drop for Home {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.0).unwrap();
        }
    }

    #[test]
    fn controls_are_discoverable_and_inspection_never_boots_a_runtime() {
        let home = Home::new("controls");
        let usage = home.read_only(&mut home.command(&["--help"]));
        assert!(usage.status.success());
        let usage = String::from_utf8(usage.stdout).unwrap();
        for name in [
            "preview",
            "start",
            "cancel",
            "results",
            "revert",
            "status",
            "restore",
            "rollback",
            "discover",
            "learning",
            "revert-learning",
        ] {
            assert!(
                usage.contains(&format!("ycoding-runtime harness {name}")),
                "missing {name}"
            );
        }
        let status = home.read_only(&mut home.command(&["status"]));
        assert!(status.status.success());
        let status = String::from_utf8(status.stdout).unwrap();
        for label in [
            "no harness lessons are stored",
            "helper decisions",
            "refinement trials",
            "Learning",
            "insufficient evidence",
            "rollback",
        ] {
            assert!(status.contains(label), "missing {label}");
        }
        for _ in 0..2 {
            let history = home.read_only(&mut home.command(&["learning"]));
            assert!(history.status.success());
            let JsonValue::Object(history) =
                parse_json(std::str::from_utf8(&history.stdout).unwrap()).unwrap()
            else {
                panic!("expected a scoped Learning report")
            };
            assert_eq!(
                history.get(&"cycles".into()),
                Some(&JsonValue::Array(Vec::new()))
            );
            assert_eq!(
                history.get(&"improvementEstablished".into()),
                Some(&JsonValue::Bool(false))
            );
            let discovery = home.read_only(&mut home.command(&[
                "discover",
                "apps/core/Cargo.toml",
                "docs/okf/memory.md",
                "docs/okf/harness.md",
                "docs/okf/product-direction.md",
            ]));
            assert_eq!(discovery.status.code(), Some(i32::from(EXIT_FAILURE)));
            assert!(String::from_utf8_lossy(&discovery.stderr).contains("disabled"));
            let results = home.read_only(&mut home.command(&["results"]));
            assert!(results.status.success());
            assert_eq!(
                parse_json(std::str::from_utf8(&results.stdout).unwrap()).unwrap(),
                JsonValue::Array(Vec::new())
            );
        }
    }

    #[test]
    fn absent_legacy_and_disabled_settings_cannot_start_trials_or_create_a_session() {
        let home = Home::new("disabled");
        for settings in [
            "{}",
            r#"{"harness":{"enabled":true,"mode":"adaptive"}}"#,
            r#"{"harness":{"enabled":false,"mode":"parallel","trials":true}}"#,
            r#"{"harness":{"enabled":true,"mode":"disabled","trials":true}}"#,
        ] {
            home.settings(settings);
            let override_ = r#"{"harness":{"enabled":true,"mode":"parallel","trials":true}}"#;
            let preview = home.preview(override_);
            assert_eq!(
                preview.get(&"eligible".into()),
                Some(&JsonValue::Bool(false))
            );
            assert_eq!(
                preview.get(&"stop".into()),
                Some(&JsonValue::String("disabled".into()))
            );
            let refused = home.read_only(
                home.command(&["start", MANIFEST])
                    .env("YCODING_CONFIG_CONTENT", override_),
            );
            assert_eq!(refused.status.code(), Some(i32::from(EXIT_FAILURE)));
            assert!(String::from_utf8_lossy(&refused.stderr).contains("disabled"));
            assert!(refused.stdout.is_empty());
        }
    }

    #[test]
    fn trial_opt_in_must_come_from_the_operator_file_not_an_override_or_link() {
        let home = Home::new("authority");
        let enabled = r#"{"harness":{"enabled":true,"trials":true,"mode":"parallel"}}"#;
        let external = home.0.join("extra.jsonc");
        fs::write(&external, enabled).unwrap();
        let result = home.read_only(
            home.command(&["start", MANIFEST])
                .env("YCODING_CONFIG", &external),
        );
        assert_eq!(result.status.code(), Some(i32::from(EXIT_FAILURE)));
        assert!(result.stdout.is_empty());
        assert!(String::from_utf8_lossy(&result.stderr).contains("disabled"));
        let config = home.0.join(".ycoding/config/ycoding.jsonc");
        fs::hard_link(&external, &config).unwrap();
        let preview = home.preview(enabled);
        assert_eq!(
            preview.get(&"stop".into()),
            Some(&JsonValue::String("disabled".into()))
        );
        fs::remove_file(&config).unwrap();
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&external, &config).unwrap();
            let preview = home.preview(enabled);
            assert_eq!(
                preview.get(&"stop".into()),
                Some(&JsonValue::String("disabled".into()))
            );
            fs::remove_file(&config).unwrap();
        }
        home.settings(enabled);
        let preview = home.preview(r#"{"harness":{"mode":"sequential"}}"#);
        assert_eq!(
            preview.get(&"stop".into()),
            Some(&JsonValue::String("invalid_limits".into()))
        );
        let preview = home.preview(r#"{"harness":{"ceiling":{"agents":["review"],"skills":["review"],"scripts":["review"],"plugins":["review"]}}}"#);
        assert_eq!(
            preview.get(&"eligible".into()),
            Some(&JsonValue::Bool(true))
        );
        assert_eq!(
            preview.get(&"reviewOnly".into()),
            Some(&JsonValue::Array(
                ["agents", "skills", "scripts", "plugins"]
                    .into_iter()
                    .map(|name| JsonValue::String(name.into()))
                    .collect()
            ))
        );
    }

    #[test]
    fn reloading_a_global_path_as_an_override_cannot_undo_revocation() {
        let home = Home::new("revocation");
        let initial = home.0.join(".ycoding/config/ycoding.json");
        fs::write(&initial, r#"{"harness":{"trials":true,"mode":"parallel"}}"#).unwrap();
        for revoked in [
            r#"{"harness":{"trials":false}}"#,
            r#"{"harness":{"mode":"disabled"}}"#,
        ] {
            home.settings(revoked);
            let result = home.read_only(
                home.command(&["start", MANIFEST])
                    .env("YCODING_CONFIG", &initial),
            );
            assert_eq!(result.status.code(), Some(i32::from(EXIT_FAILURE)));
            assert!(result.stdout.is_empty());
            assert!(String::from_utf8_lossy(&result.stderr).contains("disabled"));
        }
    }

    #[test]
    fn trials_never_choose_adaptive_learning_without_an_explicit_mode() {
        let home = Home::new("default-mode");
        for (settings, expected) in [
            (r#"{"harness":{"trials":true}}"#, "sequential"),
            (
                r#"{"harness":{"trials":true,"mode":"adaptive"}}"#,
                "adaptive",
            ),
        ] {
            home.settings(settings);
            let preview = home.preview("{}");
            assert_eq!(
                preview.get(&"eligible".into()),
                Some(&JsonValue::Bool(true))
            );
            let Some(JsonValue::Object(limits)) = preview.get(&"limits".into()) else {
                panic!("missing effective limits")
            };
            assert_eq!(
                limits.get(&"mode".into()),
                Some(&JsonValue::String(expected.into()))
            );
        }
    }

    #[test]
    fn preview_prepares_the_committed_task_and_reports_only_effective_narrowed_limits() {
        let home = Home::new("limits");
        home.settings(r#"{"harness":{"enabled":true,"trials":true,"mode":"parallel","steps":3,"max_depth":3,"max_concurrency":7,"max_tokens":24000,"max_latency_ms":10000,"min_signals":1,"recall_limit":1,"max_attempts":7,"max_cost_microusd":250000,"ceiling":{"max_items":1,"max_item_bytes":240}}}"#);
        let preview = home.preview(r#"{"harness":{"steps":2,"max_depth":9,"max_tokens":48000,"max_latency_ms":8000,"min_signals":0,"recall_limit":8,"max_cost_microusd":500000,"ceiling":{"max_items":2,"max_item_bytes":200}}}"#);
        assert_eq!(
            preview.get(&"eligible".into()),
            Some(&JsonValue::Bool(true))
        );
        assert_eq!(preview.get(&"stop".into()), Some(&JsonValue::Null));
        let Some(JsonValue::Object(limits)) = preview.get(&"limits".into()) else {
            panic!("missing effective limits")
        };
        assert_eq!(
            limits.get(&"mode".into()),
            Some(&JsonValue::String("parallel".into()))
        );
        for (name, value) in [
            ("steps", 2),
            ("maxDepth", 3),
            ("maxConcurrency", 2),
            ("maxTokens", 24000),
            ("maxLatencyMs", 8000),
            ("minSignals", 1),
            ("recallLimit", 1),
            ("maxAttempts", 7),
            ("maxCostMicrousd", 250000),
            ("maxItems", 1),
            ("maxItemBytes", 200),
        ] {
            assert_eq!(
                limits.get(&name.into()),
                Some(&JsonValue::Number(f64::from(value))),
                "{name}"
            );
        }
        for (override_, stop) in [
            (r#"{"harness":{"trials":false}}"#, "disabled"),
            (r#"{"harness":{"enabled":false}}"#, "disabled"),
            (r#"{"harness":{"mode":"disabled"}}"#, "disabled"),
            (r#"{"harness":{"max_tokens":1}}"#, "token_limit"),
            (r#"{"harness":{"max_attempts":1}}"#, "attempt_limit"),
            (
                r#"{"harness":{"min_signals":9999}}"#,
                "insufficient_signals",
            ),
            (r#"{"harness":{"max_tokens":0}}"#, "invalid_limits"),
            (r#"{"harness":{"trials":"yes"}}"#, "invalid_limits"),
            (
                r#"{"harness":{"ceiling":{"scripts":[" "]}}}"#,
                "invalid_limits",
            ),
        ] {
            let preview = home.preview(override_);
            assert_eq!(
                preview.get(&"eligible".into()),
                Some(&JsonValue::Bool(false))
            );
            assert_eq!(
                preview.get(&"stop".into()),
                Some(&JsonValue::String(stop.into()))
            );
        }
    }

    #[test]
    fn unsafe_inputs_are_usage_errors_not_task_or_service_requests() {
        let home = Home::new("validation");
        for args in [
            &["preview"][..],
            &["preview", "/private-detail/Cargo.toml"],
            &["start", "../private-detail/Cargo.toml"],
            &["start", "apps//Cargo.toml"],
            &["preview", "apps/./Cargo.toml"],
            &["start", "https://private-detail/Cargo.toml"],
            &["start", "Cargo.lock"],
            &["start", MANIFEST, "--service"],
            &[
                "start",
                MANIFEST,
                "--plugin-parent-fd",
                "3",
                "--plugin-parent-cleanup-fd",
                "4",
            ],
            &["results", "../private-detail"],
            &["cancel"],
            &["cancel", "htr_short"],
            &["cancel", "ses_0123456789abcdef0123456789"],
            &["revert", "../private-detail", "x"],
        ] {
            let output = home.read_only(&mut home.command(args));
            assert_eq!(
                output.status.code(),
                Some(i32::from(EXIT_USAGE)),
                "{args:?}"
            );
            assert!(output.stdout.is_empty());
            assert!(!String::from_utf8_lossy(&output.stderr).contains("private-detail"));
        }
    }
}

#[test]
fn native_trial_start_requires_an_idle_store_and_explicit_available_model() {
    use std::ops::Bound::Unbounded;
    use ycoding_core::{
        resources::config::Roots,
        ycoding_store::{
            Metadata, Options, Store, native, resources::RequestTable, session::SessionTable,
        },
    };
    let home = refinement::Home::new("start");
    let roots = Roots::runtime(&home.0, &home.0, &Default::default()).unwrap();
    roots.initialize().unwrap();
    let database = roots.data.join("ycoding-local.redb");
    let catalog = native::catalog(native::DatabaseKind::Core);
    let uuid = ycoding_core::meeting::store::uuid()
        .unwrap()
        .replace('-', "");
    let id = std::array::from_fn(|i| u8::from_str_radix(&uuid[i * 2..i * 2 + 2], 16).unwrap());
    Store::initialize(&database, Options::core(), catalog, Metadata::new(id, 1))
        .unwrap()
        .shutdown()
        .unwrap();
    let lease = fs::File::create_new(roots.data.join("runtime-local.lock")).unwrap();
    let start = || home.command(&["start", "apps/core/Cargo.toml"]);
    home.settings(r#"{"harness":{"enabled":true,"trials":true,"mode":"sequential"}}"#);
    lease.try_lock().unwrap();
    let busy = home.read_only(&mut start());
    assert_eq!(busy.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&busy.stderr).contains("busy"));
    lease.unlock().unwrap();
    for configured in [
        r#"{"harness":{"enabled":true,"trials":true,"mode":"sequential"}}"#,
        r#"{"harness":{"enabled":true,"trials":true,"mode":"sequential"},"model":{"providerID":"openai","model":"gpt-4o","profile":"unavailable"}}"#,
    ] {
        home.settings(configured);
        let before = tree(&roots.config);
        let result = start().output().unwrap();
        assert_eq!(result.status.code(), Some(1));
        assert!(result.stdout.is_empty());
        assert!(String::from_utf8_lossy(&result.stderr).contains("model_unavailable"));
        assert_eq!(tree(&roots.config), before);
        assert!(!roots.data.join("refinement-v1").exists());
        lease.try_lock().unwrap();
        let store = Store::open(&database, Options::core(), catalog).unwrap();
        let snapshot = store.client().snapshot().unwrap();
        assert!(
            snapshot
                .scan::<SessionTable>(Unbounded, Unbounded, 1)
                .unwrap()
                .is_empty()
        );
        assert!(
            snapshot
                .scan::<RequestTable>(Unbounded, Unbounded, 1)
                .unwrap()
                .is_empty()
        );
        drop(snapshot);
        store.shutdown().unwrap();
        lease.unlock().unwrap();
    }
}

#[test]
fn local_discovery_reports_source_checks_without_claiming_model_attempts() {
    use ycoding_core::{
        session::refinement::{Limits, Mode, Task, discover},
        tools::code_mode::Cancellation,
        ycoding_schema::{JsonValue, parse_json},
    };
    let home = refinement::Home::new("source-checks");
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .unwrap();
    let data = home.0.join(".ycoding/data");
    fs::create_dir(&data).unwrap();
    let task = Task::prepare(root, Path::new("apps/core/Cargo.toml")).unwrap();
    let history = discover(
        &task,
        &data,
        [
            "docs/okf/harness.md",
            "docs/okf/product-direction.md",
            "docs/okf/provider-usage.md",
        ],
        Limits {
            mode: Mode::Adaptive,
            max_attempts: 12,
            ..Limits::default()
        },
        &Cancellation::default(),
    )
    .unwrap();
    let cycle = history.active().unwrap();
    assert_eq!(cycle.probes, 7);
    let result = home.read_only(&mut home.command(&["results", &cycle.attempt]));
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let JsonValue::Object(row) = parse_json(std::str::from_utf8(&result.stdout).unwrap()).unwrap()
    else {
        panic!("missing source receipt")
    };
    assert_eq!(
        row.get(&"sourceChecks".into()),
        Some(&JsonValue::Number(7.0))
    );
    for key in ["attempts", "tokens", "costMicrousd"] {
        assert_eq!(row.get(&key.into()), Some(&JsonValue::Number(0.0)), "{key}");
    }
    assert_eq!(
        row.get(&"improvementEstablished".into()),
        Some(&JsonValue::Bool(false))
    );
    assert!(row.get(&"repository".into()).is_none());
    let status = home.read_only(&mut home.command(&["status"]));
    assert!(status.status.success());
    let report = String::from_utf8(status.stdout).unwrap();
    let line = report
        .lines()
        .find(|line| line.contains(&cycle.attempt))
        .unwrap();
    assert!(line.contains("7 local source checks"), "{line}");
    assert!(line.contains("0 recorded model attempts"), "{line}");
    assert!(!line.contains("no verified checks"));
}

#[test]
fn native_trial_cli_cancels_only_the_reserved_owner_and_recovers_without_dispatch() {
    use ycoding_core::{
        session::refinement::{Limits, Mode, Stop, Task},
        tools::code_mode::Cancellation,
        ycoding_schema::{JsonValue, parse_json},
    };
    let home = refinement::Home::new("receipt");
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .unwrap();
    let task = Task::prepare(root, Path::new("apps/core/Cargo.toml")).unwrap();
    let data = home.0.join(".ycoding/data");
    fs::create_dir(&data).unwrap();
    let reserve = || {
        task.reserve(
            &data,
            Limits {
                mode: Mode::Sequential,
                ..Limits::default()
            },
            &Cancellation::default(),
        )
        .unwrap()
    };
    let ticket = reserve();
    let id = ticket.id().to_owned();
    let inspect = |id: &str| {
        let result = home.read_only(&mut home.command(&["results", id]));
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        let JsonValue::Object(row) =
            parse_json(std::str::from_utf8(&result.stdout).unwrap()).unwrap()
        else {
            panic!("missing single result")
        };
        assert_eq!(row.get(&"id".into()), Some(&JsonValue::String(id.into())));
        assert_eq!(row.get(&"attempts".into()), Some(&JsonValue::Number(0.0)));
        for key in ["tokens", "costMicrousd"] {
            assert_eq!(row.get(&key.into()), Some(&JsonValue::Null), "{key}");
        }
        assert_eq!(
            row.get(&"probes".into()),
            Some(&JsonValue::Array(Vec::new()))
        );
        assert!(!row.iter().any(|(key, _)| matches!(
            key.as_str(),
            Some("ownerKey" | "repository" | "sessionID" | "input" | "answer")
        )));
        row
    };
    let first = inspect(&id);
    assert_eq!(first.get(&"finishedMs".into()), Some(&JsonValue::Null));
    let Some(JsonValue::Object(comparison)) = first.get(&"comparison".into()) else {
        panic!("missing a scoped comparison for a reservation")
    };
    assert_eq!(
        comparison.get(&"basis".into()),
        Some(&JsonValue::String("paired_holdout".into()))
    );
    assert_eq!(
        comparison.get(&"physical".into()),
        Some(&JsonValue::Number(0.0))
    );
    assert_eq!(
        comparison.get(&"pending".into()),
        Some(&JsonValue::Number(1.0))
    );
    assert!(comparison.get(&"verified".into()).is_none());
    assert!(comparison.get(&"effect".into()).is_none());
    let state = home.read_only(&mut home.command(&["status"]));
    assert!(state.status.success());
    let state = String::from_utf8(state.stdout).unwrap();
    assert!(state.contains(&id) && state.contains("running"));
    assert!(state.contains("paired_holdout") && state.contains("missing_distinct_pair"));
    assert!(state.contains("unreported tokens") && state.contains("estimated µUSD unreported"));
    let stale = home.read_only(&mut home.command(&["revert", "unrecorded", "prior"]));
    assert_eq!(stale.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&stale.stderr).contains("stale"));
    let unrelated = home.read_only(home.command(&["cancel", &id]).current_dir(&home.0));
    assert!(!unrelated.status.success());
    ticket.checkpoint().unwrap();
    for _ in 0..2 {
        let cancelled = home.command(&["cancel", &id]).output().unwrap();
        assert!(cancelled.status.success());
        assert_eq!(ticket.checkpoint(), Err(Stop::Cancelled));
        assert_eq!(
            inspect(&id).get(&"cancellationRequested".into()),
            Some(&JsonValue::Bool(true))
        );
        let state = home.read_only(&mut home.command(&["status"]));
        assert!(state.status.success());
        assert!(String::from_utf8_lossy(&state.stdout).contains("cancellation requested"));
    }
    drop(ticket);
    assert_eq!(
        inspect(&id).get(&"stop".into()),
        Some(&JsonValue::String("cancelled".into()))
    );
    let next = reserve();
    assert_ne!(next.id(), id);
    let stale = home.read_only(&mut home.command(&["cancel", &id]));
    assert!(!stale.status.success());
    next.checkpoint().unwrap();
    let interrupted = next.id().to_owned();
    drop(next);
    assert_eq!(
        inspect(&interrupted).get(&"stop".into()),
        Some(&JsonValue::String("interrupted".into()))
    );
    assert!(!data.join("repositories").exists());
}

#[path = "support/launcher.rs"]
mod launcher;

mod trial_recovery {
    use super::{launcher, now_ms};
    use std::{fs, io::Read, ops::Bound::Unbounded, path::Path, time::Duration};
    use ycoding_client::{Client, Endpoint, Scope, from_json, to_json};
    use ycoding_core::{
        exec,
        meeting::store::uuid,
        platform::{git, project_identity},
        resources::{agent, config::Roots},
        session::{lifecycle::Change, refinement, store::Service},
        ycoding_schema::{
            JsonPath, ObjectDecoder, ObjectEncoder, event, identifier::Generator, location, model,
            parse_json, permission, provider, schema::AbsolutePath, session,
        },
        ycoding_store::{
            Metadata, Options, Store, native,
            project::Project,
            resources::RequestTable,
            session::{NewEvent, PendingTable, SessionTable},
        },
    };

    const MANIFEST: &str = "apps/core/Cargo.toml";
    const TITLE: &str = "Harness² local refinement";
    const RENAMED: &str = "Review rebuild order";

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Entry {
        Startup,
        Start,
        Busy,
        Renamed,
    }

    fn entropy<const N: usize>() -> [u8; N] {
        let hex = uuid().unwrap().replace('-', "");
        std::array::from_fn(|i| u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).unwrap())
    }

    async fn first_read(endpoint: Endpoint, pid: u32, id: &session::Id) -> session::Info {
        let client = Client::connect(endpoint).await.unwrap();
        assert_eq!(client.pid(), pid);
        let params = ObjectEncoder::new().field("sessionID", id).finish();
        let reply = client
            .call(
                "session.get",
                Scope::Session(id.as_lossless().to_utf8().unwrap()),
                from_json(ObjectEncoder::new().field("params", &params).finish()),
            )
            .await
            .unwrap();
        client.shutdown().await.unwrap();
        ObjectDecoder::new(&to_json(reply).unwrap(), &JsonPath::default())
            .unwrap()
            .field("data")
            .unwrap()
    }

    fn creation(root: &Path) -> (Project, NewEvent) {
        let repo = project_identity::resolve(&git::Service::new(1024 * 1024), root).unwrap();
        let location = location::Ref {
            directory: AbsolutePath::new(repo.directory.to_str().unwrap()).unwrap(),
            workspace_id: None,
        };
        let created = now_ms() as i64;
        let project = Project {
            id: repo.id.into(),
            worktree: location.directory.as_lossless().clone(),
            vcs: repo.vcs.map(|vcs| vcs.kind.as_str().into()),
            name: None,
            icon_url: None,
            icon_url_override: None,
            icon_color: None,
            time_created: created,
            time_updated: created,
            time_initialized: None,
            sandboxes: Vec::new(),
            commands: None,
        };
        let mut generator = Generator::default();
        let id = session::Id::create(&mut generator, created as f64, entropy()).unwrap();
        let model = model::Ref {
            id: "gpt-6-astra".into(),
            provider_id: provider::Id("openai".into()),
            variant: None,
            profile: None,
        };
        let ceiling = vec![permission::Rule {
            action: "*".into(),
            resource: "*".into(),
            effect: permission::Effect("deny".into()),
        }];
        let event = NewEvent {
            id: event::Id::create(&mut generator, created as f64, entropy())
                .unwrap()
                .into_lossless(),
            aggregate_id: id.as_lossless().clone(),
            created,
            type_: "session.created.2".into(),
            data: ObjectEncoder::new()
                .field("sessionID", &id)
                .field("projectID", &project.id)
                .field("scope", &session::Scope::Bound)
                .field("location", &location)
                .field("agent", agent::DEFAULT_ID)
                .field("model", &model)
                .field("permissionCeiling", &ceiling)
                .field("title", TITLE)
                .field("created", &(created as f64))
                .finish(),
        };
        (project, event)
    }

    fn exercise(entry: Entry) {
        let path = std::env::temp_dir().join(uuid().unwrap());
        fs::create_dir(&path).unwrap();
        let directory = launcher::Directory(path);
        let roots = Roots::development(&directory.0).unwrap();
        roots.initialize().unwrap();
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(2)
            .unwrap();
        let task = refinement::Task::prepare(root, Path::new(MANIFEST)).unwrap();
        let database = roots.data.join("ycoding-local.redb");
        let lease = fs::File::create_new(roots.data.join("runtime-local.lock")).unwrap();
        lease.try_lock().unwrap();
        let catalog = native::catalog(native::DatabaseKind::Core);
        let db = Store::initialize(
            &database,
            Options::core(),
            catalog,
            Metadata::new(entropy(), 1),
        )
        .unwrap();
        let store = Service::for_refinement(db.client());
        let driver = exec::build_runtime().unwrap();
        let (project, event) = creation(root);
        let id = session::Id::new(event.aggregate_id.clone()).unwrap();
        driver
            .block_on(store.record_project(project, None))
            .unwrap();
        let owner = driver
            .block_on(refinement::begin_owner(&roots.data, &store, &task, &event))
            .unwrap();
        let created = driver.block_on(store.create(event)).unwrap();
        assert!(
            created.id == id && created.time.archived.is_none() && created.time.removed.is_none()
        );
        if entry == Entry::Renamed {
            assert!(
                driver
                    .block_on(store.change(&id, Change::Rename(RENAMED.into())))
                    .unwrap()
            );
        }
        let before = store.log(&id, None, 3).unwrap();
        drop(store);
        db.shutdown().unwrap();
        lease.unlock().unwrap();
        let held = (entry == Entry::Busy).then_some(owner);
        let mut command = directory.command("", "local");
        command
            .current_dir(root)
            .env("CFFIXED_USER_HOME", directory.0.join("home"))
            .env("GIT_OPTIONAL_LOCKS", "0")
            .env("YCODING_DISABLE_AUTOUPDATE", "1")
            .env("YCODING_DISABLE_UPDATE_CHECK", "1");
        let observed = if entry == Entry::Start {
            fs::write(
                roots.config.join("ycoding.jsonc"),
                r#"{"harness":{"enabled":true,"trials":true,"mode":"sequential"}}"#,
            )
            .unwrap();
            let mut child = launcher::Runtime::spawn(command, &["harness", "start", MANIFEST]);
            assert_eq!(child.wait().code(), Some(1));
            let mut error = String::new();
            child
                .child
                .stderr
                .take()
                .unwrap()
                .take(8192)
                .read_to_string(&mut error)
                .unwrap();
            assert!(error.contains("model_unavailable"));
            None
        } else {
            let password = uuid().unwrap();
            command.env("YCODING_PASSWORD", &password);
            let mut child = launcher::Runtime::spawn(
                command,
                &["serve", "--stdio", "--hostname", "127.0.0.1", "--port", "0"],
            );
            let url = launcher::string(&parse_json(&child.ready()).unwrap(), "url");
            assert!(url.starts_with("http://127.0.0.1:"));
            let endpoint = Endpoint::explicit(&url, Some(password)).unwrap();
            let info = driver
                .block_on(exec::timeout(
                    Duration::from_secs(20),
                    first_read(endpoint, child.child.id(), &id),
                ))
                .unwrap();
            drop(child.child.stdin.take());
            assert!(child.wait().success());
            Some(info)
        };
        drop(held);
        lease.try_lock().unwrap();
        let db = Store::open(&database, Options::core(), catalog).unwrap();
        let store = Service::for_refinement(db.client());
        let info = store.get(&id).unwrap().unwrap();
        assert!(
            observed.is_none_or(|live| live == info),
            "first Session read disagrees with the closed store"
        );
        let log = store.log(&id, None, 4).unwrap();
        if matches!(entry, Entry::Busy | Entry::Renamed) {
            assert!(info.time.archived.is_none() && info.time.removed.is_none() && log == before);
            let (cause, title) = if entry == Entry::Busy {
                ("cause=busy", TITLE)
            } else {
                ("cause=scope", RENAMED)
            };
            assert_eq!(info.title.as_str(), Some(title));
            let records = fs::read_to_string(roots.log.join("ycoding-local.log")).unwrap();
            assert!(
                records
                    .lines()
                    .any(|line| line.contains("stage=refinement_recovery") && line.contains(cause)),
                "missing deferred recovery: {cause}"
            );
        } else {
            assert!(
                info.time.archived.is_some() && info.time.removed.is_some(),
                "abandoned trial still in workspace"
            );
            assert_eq!(log.events.len(), 2);
            assert!(log.events.starts_with(&before.events));
            assert_eq!(
                log.events[1].event.0.event_type.as_str(),
                Some("session.archived")
            );
        }
        let snapshot = db.client().snapshot().unwrap();
        assert_eq!(
            snapshot
                .scan::<SessionTable>(Unbounded, Unbounded, 2)
                .unwrap()
                .len(),
            1
        );
        assert!(
            snapshot
                .scan::<PendingTable>(Unbounded, Unbounded, 1)
                .unwrap()
                .is_empty()
        );
        assert!(
            snapshot
                .scan::<RequestTable>(Unbounded, Unbounded, 1)
                .unwrap()
                .is_empty()
        );
        drop(snapshot);
        drop(store);
        db.shutdown().unwrap();
        assert!(
            refinement::results(&roots.data, task.repository())
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn startup_retires_abandoned_owner_before_serving() {
        exercise(Entry::Startup);
    }

    #[test]
    fn start_retires_abandoned_owner_before_model_preflight() {
        exercise(Entry::Start);
    }

    #[test]
    fn startup_serves_while_trial_owner_is_busy() {
        exercise(Entry::Busy);
    }

    #[test]
    fn startup_serves_without_retiring_changed_owner() {
        exercise(Entry::Renamed);
    }

    #[test]
    fn discover_refuses_queued_input_before_reservation_with_a_free_lease() {
        use ycoding_client::Location;
        use ycoding_core::ycoding_schema::{
            JsonValue, schema::NonNegativeInt, session_delivery::Delivery, session_message,
            session_pending,
        };

        const INPUT: &str = "Keep this prompt queued until I resume it.";
        let path = std::env::temp_dir().join(uuid().unwrap());
        fs::create_dir(&path).unwrap();
        let directory = launcher::Directory(path);
        let roots = Roots::development(&directory.0).unwrap();
        let project = directory.0.join("project");
        fs::create_dir(&project).unwrap();
        assert_eq!(
            launcher::runtime_binary(),
            Path::new(env!("CARGO_BIN_EXE_ycoding-runtime"))
        );
        let command = || {
            let mut command = directory.command(env!("CARGO_PKG_VERSION"), "local");
            command
                .env("CFFIXED_USER_HOME", directory.0.join("home"))
                .env("YCODING_DISABLE_AUTOUPDATE", "1")
                .env("YCODING_DISABLE_UPDATE_CHECK", "1")
                .env("GIT_OPTIONAL_LOCKS", "0");
            command
        };
        let password = uuid().unwrap();
        let mut serve = command();
        serve
            .current_dir(&project)
            .env("YCODING_PASSWORD", &password);
        let mut runtime = launcher::Runtime::spawn(
            serve,
            &["serve", "--stdio", "--hostname", "127.0.0.1", "--port", "0"],
        );
        let url = launcher::string(&parse_json(&runtime.ready()).unwrap(), "url");
        assert!(url.starts_with("http://127.0.0.1:"));
        let endpoint = Endpoint::explicit(&url, Some(password)).unwrap();
        let (id, input, admitted) = exec::build_runtime()
            .unwrap()
            .block_on(exec::timeout(Duration::from_secs(30), async {
                let client = Client::connect(endpoint).await.unwrap();
                assert_eq!(client.pid(), runtime.child.id());
                let call = async |name: &str, scope: Scope, body: JsonValue| -> JsonValue {
                    let result = client.call(name, scope, from_json(body)).await.unwrap();
                    ObjectDecoder::new(&to_json(result).unwrap(), &JsonPath::default())
                        .unwrap()
                        .field("data")
                        .unwrap()
                };
                let created = call(
                    "session.create",
                    Scope::Location(Location {
                        directory: project.to_str().unwrap().into(),
                        workspace_id: None,
                    }),
                    parse_json(r#"{"payload":{"title":"Queued discovery control"}}"#).unwrap(),
                )
                .await;
                let owner = launcher::string(&created, "id");
                let params = ObjectEncoder::new()
                    .field("sessionID", owner.as_str())
                    .finish();
                let payload = ObjectEncoder::new()
                    .field("text", INPUT)
                    .field("delivery", "queue")
                    .field("resume", &false)
                    .finish();
                let receipt = call(
                    "session.prompt",
                    Scope::Session(owner.clone()),
                    ObjectEncoder::new()
                        .field("params", &params)
                        .field("payload", &payload)
                        .finish(),
                )
                .await;
                assert_eq!(launcher::string(&receipt, "sessionID"), owner);
                assert_eq!(launcher::string(&receipt, "delivery"), "queue");
                assert_eq!(launcher::string(&receipt, "type"), "user");
                let input = session_message::Id::new(launcher::string(&receipt, "id")).unwrap();
                let admitted = ObjectDecoder::new(&receipt, &JsonPath::default())
                    .unwrap()
                    .field::<NonNegativeInt>("admittedSeq")
                    .unwrap()
                    .get();
                let active =
                    call("session.active", Scope::Machine, parse_json("{}").unwrap()).await;
                assert!(matches!(active, JsonValue::Object(rows) if rows.is_empty()));
                client.shutdown().await.unwrap();
                (session::Id::new(owner).unwrap(), input, admitted)
            }))
            .unwrap();
        drop(runtime.child.stdin.take());
        assert!(runtime.wait().success());
        drop(runtime);

        let database = roots.data.join("ycoding-local.redb");
        let lease = fs::OpenOptions::new()
            .write(true)
            .open(roots.data.join("runtime-local.lock"))
            .unwrap();
        let inspect = || {
            lease.try_lock().expect("the runtime lease must be free");
            let db = Store::open(
                &database,
                Options::core(),
                native::catalog(native::DatabaseKind::Core),
            )
            .unwrap();
            let store = Service::for_refinement(db.client());
            let index = store.index_snapshot().unwrap();
            assert_eq!(index.len(), 1);
            assert!(index.activity.running.is_empty());
            assert!(index.status.active_tasks.is_empty());
            assert!(index.status.active_goal_sessions.is_empty());
            assert!(index.status.durable_waiting.is_empty());
            assert_eq!(index.status.pending_sessions.len(), 1);
            assert!(index.status.pending_sessions.contains(id.as_lossless()));
            let pending = store.pending(&input).unwrap().unwrap();
            let session_pending::LegacyInfo::User(user) = pending.info().unwrap() else {
                panic!("lost queued user input")
            };
            assert_eq!(user.session_id, id);
            assert_eq!(user.id, input);
            assert_eq!(user.delivery, Delivery::Queue);
            assert_eq!(user.data.text.as_str(), Some(INPUT));
            let receipt = store.admission(&id, &input, "user").unwrap().unwrap();
            assert_eq!(pending.admitted_seq, admitted);
            assert_eq!(receipt.admitted_seq, admitted);
            assert!(store.message(&input).unwrap().is_none());
            let log = store.log(&id, None, 16).unwrap();
            assert_eq!(log.events.last().map(|entry| entry.seq), log.watermark);
            assert!(log.events.iter().any(|e| e.seq == admitted
                && e.event.0.event_type.as_str() == Some("session.input.admitted")));
            assert!(!log.events.iter().any(|e| matches!(
                e.event.0.event_type.as_str(),
                Some(
                    "session.input.promoted"
                        | "session.input.consumed"
                        | "session.execution.started"
                        | "session.step.started"
                )
            )));
            let snapshot = db.client().snapshot().unwrap();
            assert_eq!(
                snapshot
                    .scan::<PendingTable>(Unbounded, Unbounded, 2)
                    .unwrap()
                    .len(),
                1
            );
            assert!(
                snapshot
                    .scan::<RequestTable>(Unbounded, Unbounded, 1)
                    .unwrap()
                    .is_empty()
            );
            let info = store.get(&id).unwrap().unwrap();
            drop((snapshot, index, store));
            db.shutdown().unwrap();
            lease.unlock().unwrap();
            (info, log, pending, receipt)
        };
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(2)
            .unwrap();
        let task = refinement::Task::prepare(root, Path::new(MANIFEST)).unwrap();
        fs::write(
            roots.config.join("ycoding.jsonc"),
            r#"{"harness":{"enabled":true,"trials":true,"mode":"adaptive","max_attempts":12}}"#,
        )
        .unwrap();
        let before = inspect();
        let budget = roots.data.join("refinement-v1");
        assert!(!budget.try_exists().unwrap());
        for _ in 0..2 {
            let result = command()
                .current_dir(root)
                .args([
                    "harness",
                    "discover",
                    MANIFEST,
                    "docs/okf/harness.md",
                    "docs/okf/product-direction.md",
                    "docs/okf/provider-usage.md",
                ])
                .output()
                .unwrap();
            assert_eq!(inspect(), before, "discovery changed the queued Session");
            assert_eq!(
                result.status.code(),
                Some(i32::from(ycoding_runtime::launch::EXIT_FAILURE))
            );
            assert!(result.stdout.is_empty());
            assert_eq!(
                std::str::from_utf8(&result.stderr).unwrap().trim(),
                "Harness trial: busy"
            );
            assert!(
                !budget.try_exists().unwrap(),
                "busy discovery entered the reservation path"
            );
            assert!(
                refinement::results(&roots.data, task.repository())
                    .unwrap()
                    .is_empty()
            );
            assert!(
                refinement::learning(&roots.data, task.repository())
                    .unwrap()
                    .cycles
                    .is_empty()
            );
        }
    }
}

fn now_ms() -> u128 {
    std::time::UNIX_EPOCH.elapsed().unwrap().as_millis()
}

fn parse(line: &str) -> Result<Parsed, LaunchError> {
    let args = line
        .split_whitespace()
        .map(str::to_owned)
        .collect::<Vec<_>>();
    parse_launch(&args, |key| (key == "HOME").then(|| "/synthetic".into()))
}

fn tree(directory: &Path) -> Vec<(PathBuf, Option<Vec<u8>>)> {
    let mut entries = fs::read_dir(directory)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect::<Vec<_>>();
    entries.sort();
    entries
        .into_iter()
        .flat_map(|path| {
            if path.is_dir() {
                let mut nested = vec![(path.clone(), None)];
                nested.extend(tree(&path));
                nested
            } else {
                let content = fs::read(&path).unwrap();
                vec![(path, Some(content))]
            }
        })
        .collect()
}

#[test]
fn status_and_restore_select_their_own_action() {
    for (line, restores) in [("harness status", false), ("harness restore", true)] {
        let parsed = parse(line);
        assert!(
            matches!(&parsed, Ok(Parsed::HarnessLessons { restore, .. }) if *restore == restores),
            "{line}: {parsed:?}"
        );
    }
}

#[test]
fn every_other_command_form_in_the_usage_text_is_accepted() {
    for line in [
        "",
        "serve",
        "serve --hostname 127.0.0.1 --port 0 --service --cors http://localhost --meeting",
        "serve --stdio --frontend-executable /opt/ycoding",
    ] {
        assert!(matches!(parse(line), Ok(Parsed::Run(_))), "{line}");
    }
    assert!(matches!(parse("compact"), Ok(Parsed::Compact(_))));
    assert!(matches!(parse("--paths"), Ok(Parsed::Paths(_))));
    assert!(matches!(parse("--help"), Ok(Parsed::Help)));
    assert!(matches!(parse("--version"), Ok(Parsed::Version(_))));
    assert!(matches!(
        parse("harness report pairs.json"),
        Ok(Parsed::HarnessReport(path)) if path == Path::new("pairs.json")
    ));
    for scope in ["user", "repository"] {
        for (action, validates) in [("validate", true), ("adopt", false)] {
            let line = format!("harness {action} {scope} AGENTS.md before after");
            assert!(
                matches!(
                    parse(&line),
                    Ok(Parsed::HarnessAdopt {
                        operation: HarnessOperation::Adopt { validate_only, .. },
                        ..
                    }) if validate_only == validates
                ),
                "{line}"
            );
        }
    }
    assert!(matches!(
        parse("harness rollback transaction before after"),
        Ok(Parsed::HarnessAdopt {
            operation: HarnessOperation::Rollback { .. },
            ..
        })
    ));
    assert!(matches!(
        parse("harness plugin-init identity binary"),
        Ok(Parsed::HarnessPluginInit { .. })
    ));
}

#[test]
fn unknown_harness_words_and_extra_words_are_refused() {
    for line in [
        "harness",
        "harness bogus",
        "harness status extra",
        "harness restore extra",
        "harness status --paths",
        "harness restore one two",
    ] {
        assert!(matches!(parse(line), Err(LaunchError::Usage(_))), "{line}");
    }
}

#[cfg(unix)]
#[test]
fn status_writes_nothing_and_restore_keeps_existing_files() {
    use std::os::unix::fs::symlink;

    let home = std::env::temp_dir().join(format!("ycoding-harness-readonly-{}", now_ms()));
    let harness = home.join(".ycoding/data/repositories/repo_fixture/harness");
    let lessons = "repository/repo_fixture/experiences";
    let archive = harness.join("experience-archive").join(lessons);
    let current = harness.join("experience").join(lessons);
    let legacy = home.join(".local/share/ycoding/marker");
    for directory in [archive.as_path(), &current, legacy.parent().unwrap()] {
        fs::create_dir_all(directory).unwrap();
    }
    fs::write(archive.join("one.md"), "archived one").unwrap();
    fs::write(archive.join("two.md"), "archived two").unwrap();
    fs::write(current.join("one.md"), "kept").unwrap();
    for name in ["folder.md", "dangling.md", "linked.md"] {
        fs::write(archive.join(name), name).unwrap();
    }
    let outside = home.join("outside");
    fs::create_dir_all(&outside).unwrap();
    fs::create_dir_all(current.join("folder.md")).unwrap();
    symlink(outside.join("absent"), current.join("dangling.md")).unwrap();
    fs::write(outside.join("linked"), "outside").unwrap();
    symlink(outside.join("linked"), current.join("linked.md")).unwrap();
    let other = "repository/repo_linked/experiences";
    let archived_other = harness.join("experience-archive").join(other);
    fs::create_dir_all(&archived_other).unwrap();
    fs::write(archived_other.join("behind.md"), "behind a link").unwrap();
    let linked_folder = harness.join("experience/repository/repo_linked");
    symlink(&outside, &linked_folder).unwrap();
    fs::write(&legacy, "legacy").unwrap();
    let archived = tree(&harness.join("experience-archive"));
    let run = |action: &str| {
        let result = Command::new(env!("CARGO_BIN_EXE_ycoding-runtime"))
            .args(["harness", action])
            .env_clear()
            .env("HOME", &home)
            .env("TMPDIR", &home)
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        String::from_utf8(result.stdout).unwrap()
    };
    fs::remove_file(current.join("dangling.md")).unwrap();
    fs::remove_file(&linked_folder).unwrap();
    let emulator = home.join(".cache/rosetta");
    fs::create_dir_all(&emulator).unwrap();
    let written = || {
        tree(&home)
            .into_iter()
            .filter(|(path, _)| path == &emulator || !path.starts_with(&emulator))
            .collect::<Vec<_>>()
    };
    let before = written();
    run("status");
    assert_eq!(written(), before, "status must write nothing");
    symlink(outside.join("absent"), current.join("dangling.md")).unwrap();
    symlink(&outside, &linked_folder).unwrap();
    let kept = [
        current.join("dangling.md"),
        current.join("folder.md"),
        current.join("linked.md"),
        current.join("one.md"),
        linked_folder.clone(),
    ];
    let listed = |output: &str| {
        for path in &kept {
            assert!(
                output.contains(&format!("\n  {}", path.display())),
                "{path:?}: {output}"
            );
        }
    };
    let first = run("restore");
    assert!(first.contains("1 earlier lesson files restored"), "{first}");
    assert!(first.contains("5 paths already there"), "{first}");
    listed(&first);
    assert_eq!(fs::read_to_string(current.join("one.md")).unwrap(), "kept");
    assert_eq!(
        fs::read_to_string(current.join("two.md")).unwrap(),
        "archived two"
    );
    assert!(!outside.join("absent").exists());
    assert_eq!(
        fs::read_to_string(outside.join("linked")).unwrap(),
        "outside"
    );
    assert!(!outside.join("experiences").exists());
    let second = run("restore");
    assert!(!second.contains("lesson files restored"), "{second}");
    assert!(second.contains("6 paths already there"), "{second}");
    listed(&second);
    assert_eq!(tree(&harness.join("experience-archive")), archived);
    assert_eq!(fs::read_to_string(&legacy).unwrap(), "legacy");
    fs::remove_dir_all(home).unwrap();
}

#[test]
fn comparison_retention_refuses_undated_expired_and_linkable_native_receipts() {
    let path = std::env::temp_dir().join(format!(
        "ycoding-harness-comparison-retention-{}.json",
        std::process::id()
    ));
    let native = r#"{"source":"recorded","measurement":"native-dry-run","task":"harness-task-fixture","round":1,"phase":"candidate","baseline":{"outcome":"completed","tokens":20,"latencyMs":15},"pairs":[],"unpaired":[{"reason":"mismatched-execution"}]}"#;
    let with = |fields: &str| format!("{{{fields},{}", &native[1..]);
    let now = now_ms();
    for (input, error) in [
        (native.to_owned(), Some("no trusted retention timestamp")),
        (
            with(&format!(r#""recordedAtMs":{}"#, now - 8 * 86_400_000)),
            Some("expired"),
        ),
        (
            with(&format!(r#""recordedAtMs":{now},"runID":"evt_fixture""#)),
            Some("legacy identifier"),
        ),
        (
            with(&format!(r#""recordedAtMs":{now},"runRef":"fixture""#)),
            Some("legacy identifier"),
        ),
        (with(&format!(r#""recordedAtMs":{now}"#)), None),
    ] {
        fs::write(&path, &input).unwrap();
        let result = Command::new(env!("CARGO_BIN_EXE_ycoding-runtime"))
            .args(["harness", "report"])
            .arg(&path)
            .output()
            .unwrap();
        if let Some(error) = error {
            assert!(!result.status.success());
            assert!(result.stdout.is_empty());
            assert!(String::from_utf8_lossy(&result.stderr).contains(error));
        } else {
            assert!(
                result.status.success(),
                "{}",
                String::from_utf8_lossy(&result.stderr)
            );
        }
        assert_eq!(fs::read_to_string(&path).unwrap(), input);
    }
    fs::remove_file(path).unwrap();
}

#[cfg(target_os = "linux")]
#[test]
fn native_operator_adoption_commits_only_exact_approved_bytes() {
    use ycoding_core::platform::{git, worktree};

    let root = std::env::temp_dir().join(format!("ycoding-native-adoption-{}", std::process::id()));
    let config_home = root.join("config");
    let state_home = root.join("state");
    let data_home = root.join("data");
    let config = config_home.join("ycoding");
    let state = state_home.join("ycoding/harness");
    let checkout = root.join("checkout");
    fs::create_dir_all(&config).unwrap();
    fs::create_dir_all(&state).unwrap();
    fs::create_dir_all(data_home.join("ycoding")).unwrap();
    fs::create_dir_all(&checkout).unwrap();
    assert!(
        Command::new("git")
            .args(["init", "--quiet"])
            .current_dir(&checkout)
            .status()
            .unwrap()
            .success()
    );
    let repo = git::Service::new(64 * 1024)
        .discover(&checkout)
        .unwrap()
        .unwrap();
    let key = worktree::repository_key(&repo, "test", &checkout).unwrap();
    let source = config.join("AGENTS.md");
    let before = root.join("before");
    let after = root.join("after");
    fs::write(&source, b"abc").unwrap();
    fs::write(&before, b"abc").unwrap();
    fs::write(&after, b"").unwrap();
    let command = |arguments: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_ycoding-runtime"))
            .args(arguments)
            .arg(&before)
            .arg(&after)
            .current_dir(&checkout)
            .env("HOME", &root)
            .env("XDG_CONFIG_HOME", &config_home)
            .env("XDG_STATE_HOME", &state_home)
            .env("XDG_DATA_HOME", &data_home)
            .env_remove("YCODING_CONFIG_DIR")
            .env_remove("YCODING_CHANNEL")
            .output()
            .unwrap()
    };
    let invoke = || command(&["harness", "adopt", "user", "AGENTS.md"]);
    assert!(!invoke().status.success());
    fs::write(
        config.join("ycoding.jsonc"),
        r#"{"harness":{"enabled":true}}"#,
    )
    .unwrap();
    assert!(!invoke().status.success());
    assert_eq!(fs::read(&source).unwrap(), b"abc");
    fs::write(state.join("approvals.json"), format!(
        r#"{{"schemaVersion":1,"plugins":[],"resources":[{{"repositoryId":"{key}","scope":"user","path":"AGENTS.md","beforeSha256":"ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad","afterSha256":"e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"}}]}}"#
    )).unwrap();
    let adopted = invoke();
    assert!(
        adopted.status.success(),
        "{}",
        String::from_utf8_lossy(&adopted.stderr)
    );
    assert!(fs::read(&source).unwrap().is_empty());
    assert!(!invoke().status.success());
    let lineage = data_home
        .join("ycoding/repositories")
        .join(&key)
        .join("harness/adoptions");
    let records = fs::read_dir(&lineage)
        .unwrap()
        .map(|entry| fs::read_to_string(entry.unwrap().path()).unwrap())
        .collect::<Vec<_>>();
    assert!(records.iter().any(|item| item.contains("\"committed\"")));
    assert!(
        records
            .iter()
            .any(|item| item.contains("\"conflict-before-exchange\""))
    );
    let transaction = String::from_utf8(adopted.stdout).unwrap();
    let transaction = transaction.trim();
    assert!(lineage.join(format!("{transaction}.jsonl")).is_file());
    let rollback = || command(&["harness", "rollback", transaction]);
    assert!(!rollback().status.success());
    let path = state.join("approvals.json");
    let mut approvals = fs::read_to_string(&path).unwrap();
    approvals = approvals
        .replace(
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
            "SWAP",
        )
        .replace(
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
        )
        .replace(
            "SWAP",
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
        );
    fs::write(path, approvals).unwrap();
    let restored = rollback();
    assert!(
        restored.status.success(),
        "{}",
        String::from_utf8_lossy(&restored.stderr)
    );
    assert_eq!(fs::read(&source).unwrap(), b"abc");
    assert!(fs::read_dir(lineage).unwrap().any(|entry| {
        let body = fs::read_to_string(entry.unwrap().path()).unwrap();
        body.contains(&format!("\"rollbackOf\":\"{transaction}\""))
            && body.contains("\"committed\"")
    }));
    // The active #96 role layout is editable, but adoption cannot change
    // agent configuration frontmatter even with a matching byte grant.
    let role = config.join("agents/god.md");
    fs::create_dir_all(role.parent().unwrap()).unwrap();
    let original = b"---\nbuiltin_role: true\ndescription: God\n---\nOriginal role.\n";
    let modified_permissions = b"---\nbuiltin_role: true\ndescription: God\npermissions:\n  bash: allow\n---\nRevised role.\n";
    let revised_body = b"---\nbuiltin_role: true\ndescription: God\n---\nRevised role.\n";
    fs::write(&role, original).unwrap();
    fs::write(&before, original).unwrap();
    let approve = |replacement: &[u8]| {
        use ycoding_core::resources::memory::format::sha256;
        fs::write(&after, replacement).unwrap();
        fs::write(
            state.join("approvals.json"),
            format!(
                r#"{{"schemaVersion":1,"plugins":[],"resources":[{{"repositoryId":"{key}","scope":"user","path":"agents/god.md","beforeSha256":"{}","afterSha256":"{}"}}]}}"#,
                sha256(original), sha256(replacement),
            ),
        )
        .unwrap();
    };
    let adopt_role = || command(&["harness", "adopt", "user", "agents/god.md"]);
    approve(modified_permissions);
    let denied = adopt_role();
    assert!(!denied.status.success());
    assert!(String::from_utf8_lossy(&denied.stderr).contains("must preserve frontmatter"));
    assert_eq!(fs::read(&role).unwrap(), original);
    approve(revised_body);
    let validate = || command(&["harness", "validate", "user", "agents/god.md"]);
    let entries = || {
        fs::read_dir(
            data_home
                .join("ycoding/repositories")
                .join(&key)
                .join("harness/adoptions"),
        )
        .unwrap()
        .count()
    };
    let count = entries();
    let preflight = validate();
    assert!(
        preflight.status.success(),
        "{}",
        String::from_utf8_lossy(&preflight.stderr)
    );
    assert_eq!(preflight.stdout, b"valid\n");
    assert_eq!(fs::read(&role).unwrap(), original);
    assert_eq!(entries(), count);
    fs::write(&role, b"concurrent edit").unwrap();
    assert!(!validate().status.success());
    assert_eq!(entries(), count);
    fs::write(&role, original).unwrap();

    let revised = adopt_role();
    assert!(
        revised.status.success(),
        "{}",
        String::from_utf8_lossy(&revised.stderr)
    );
    assert_eq!(fs::read(&role).unwrap(), revised_body);
    let roots = ycoding_core::resources::config::Roots::runtime(
        &root,
        &root,
        &[
            (
                "XDG_CONFIG_HOME".to_string(),
                config_home.display().to_string(),
            ),
            (
                "XDG_STATE_HOME".to_string(),
                state_home.display().to_string(),
            ),
            ("XDG_DATA_HOME".to_string(), data_home.display().to_string()),
        ]
        .into(),
    )
    .unwrap();
    roots.initialize().unwrap();
    let agents = ycoding_core::resources::agent::builtin::catalog(
        &roots,
        ycoding_core::ycoding_schema::session_scope::Scope::Bound,
    )
    .unwrap();
    let system = agents
        .iter()
        .find(|agent| agent.id.as_str() == Some("god"))
        .and_then(|agent| agent.system.as_ref())
        .and_then(|system| system.as_str())
        .unwrap();
    assert!(system.contains("Revised role."));
    assert!(!system.contains("Original role."));
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn native_report_distinguishes_fixture_pipeline_from_improvement() {
    let path = std::env::temp_dir().join(format!(
        "ycoding-harness-report-{}.json",
        std::process::id()
    ));
    let fixture = r#"{"source":"synthetic","pairs":[{"task":"fixture","baseline":{"outcome":"failed","tokens":20,"latencyMs":15},"candidate":{"outcome":"completed","tokens":30,"latencyMs":12}}]}"#;
    let run = || {
        Command::new(env!("CARGO_BIN_EXE_ycoding-runtime"))
            .args(["harness", "report"])
            .arg(&path)
            .output()
            .unwrap()
    };
    fs::write(&path, fixture).unwrap();
    let result = run();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let report = String::from_utf8(result.stdout).unwrap();
    assert!(report.contains(r#""basis":"pipeline-fixture""#));
    assert!(report.contains(r#""improvementEstablished":false"#));
    assert!(report.contains(r#""tokenDelta":10"#));
    assert!(report.contains(r#""latencyMsDelta":-3"#));
    fs::write(&path, fixture.replace(r#""tokens":20"#, r#""tokens":null"#)).unwrap();
    let result = run();
    assert!(result.status.success());
    let partial = String::from_utf8(result.stdout).unwrap();
    assert!(partial.contains(r#""tokens":null"#));
    assert!(!partial.contains("tokenDelta"));
    assert!(partial.contains(r#""latencyMsDelta":-3"#));
    fs::write(&path, fixture.replace("synthetic", "recorded")).unwrap();
    let result = run();
    assert!(result.status.success());
    assert!(
        String::from_utf8(result.stdout)
            .unwrap()
            .contains("observational-pairs")
    );
    fs::write(&path, fixture.replace(r#""tokens":20"#, r#""tokens":-1"#)).unwrap();
    assert!(!run().status.success());
    let unmatched = format!(
        r#"{{"source":"recorded","measurement":"native-dry-run","recordedAtMs":{},"task":"harness-task-fixture","round":1,"phase":"candidate","baseline":{{"outcome":"completed","tokens":20,"latencyMs":15}},"pairs":[],"unpaired":[{{"reason":"mismatched-execution"}}]}}"#,
        now_ms()
    );
    fs::write(&path, &unmatched).unwrap();
    let result = run();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let report = String::from_utf8(result.stdout).unwrap();
    assert!(report.contains("mismatched-execution"));
    assert!(!report.contains("tokenDelta"));
    for reason in [
        "baseline-sufficient",
        "proposal-unavailable",
        "proposal-invalid",
    ] {
        fs::write(&path, unmatched.replace("mismatched-execution", reason)).unwrap();
        let result = run();
        assert!(result.status.success(), "{reason}");
        let report = String::from_utf8(result.stdout).unwrap();
        assert!(report.contains(reason));
        assert!(!report.contains("tokenDelta"));
    }
    let wrong_pair = fixture
        .replace(r#""source":"synthetic""#, &format!(r#""source":"recorded","measurement":"native-dry-run","recordedAtMs":{},"task":"harness-task-other","round":1,"phase":"candidate","baseline":{{"outcome":"failed","tokens":20,"latencyMs":15}}"#, now_ms()))
        .replace(r#""task":"fixture""#, &format!(r#""task":"harness-task-fixture","candidateID":"{}""#, "c".repeat(64)));
    fs::write(&path, wrong_pair).unwrap();
    let result = run();
    assert!(!result.status.success());
    assert!(
        String::from_utf8_lossy(&result.stderr).contains("does not match its task and baseline")
    );
    fs::remove_file(path).unwrap();
}

#[test]
fn paired_report_refuses_dry_run_verification_and_keeps_actual_cost_separate() {
    let path = std::env::temp_dir().join(format!(
        "ycoding-harness-lineage-{}.json",
        std::process::id()
    ));
    let run = |input: &str| {
        fs::write(&path, input).unwrap();
        Command::new(env!("CARGO_BIN_EXE_ycoding-runtime"))
            .args(["harness", "report"])
            .arg(&path)
            .output()
            .unwrap()
    };
    let metrics = |tokens, cost| {
        format!(
            r#"{{"outcome":"completed","tokens":{tokens},"latencyMs":12,"tokenBasis":"measured","costMicrousd":{cost}}}"#
        )
    };
    let recorded = format!(
        r#"{{"source":"recorded","pairs":[{{"task":"opaque","baseline":{},"candidate":{}}}]}}"#,
        metrics(20, 8),
        metrics(22, 11)
    );
    let output = run(&recorded);
    assert!(output.status.success());
    let report = String::from_utf8(output.stdout).unwrap();
    assert!(report.contains(r#""costMicrousdDelta":3"#));
    assert!(report.contains(r#""improvementEstablished":false"#));
    let finding = "a".repeat(64);
    let candidate = "b".repeat(64);
    let version = "a".repeat(32);
    let baseline = r#"{"outcome":"completed","tokens":30,"latencyMs":20,"tokenBasis":"estimated","costMicrousd":null}"#;
    let dry = format!(
        r#"{{
        "source":"recorded","measurement":"native-dry-run","recordedAtMs":{},"task":"harness-task-fixture","round":1,"phase":"verification",
        "finding": {{"id":"{finding}","kind":"baseline-screening","baseVersion":"hv_{version}","evidenceIDs":[]}},
        "result":"fixture-verified","parentCandidateIDs":["{candidate}"], "baseline":{baseline},
        "pairs":[{{"task":"harness-task-fixture","candidateID":"{candidate}","findingID":"{finding}","baseline":{baseline},"candidate":{baseline},"eligibility":"eligible"}}],"unpaired":[]
    }}"#,
        now_ms()
    );
    assert!(!run(&dry).status.success());
    let dry = dry.replace("fixture-verified", "advisory-only");
    let output = run(&dry);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report = String::from_utf8(output.stdout).unwrap();
    assert!(report.contains(r#""reportedFixtureVerification":false"#));
    assert!(!report.contains("costMicrousdDelta"));
    let mismatched = dry.replace(
        &format!(r#""findingID":"{finding}""#),
        &format!(r#""findingID":"{}""#, "c".repeat(64)),
    );
    assert!(!run(&mismatched).status.success());
    fs::remove_file(path).unwrap();
}

#[test]
fn status_and_restore_cover_every_repository_store() {
    let root = std::env::temp_dir().join(format!("ycoding-harness-status-{}", now_ms()));
    let data = root.join("data");
    let harness = data.join("ycoding/repositories/repo_fixture/harness");
    let lesson = harness.join("experience/repository/repo_fixture/experiences/one.md");
    std::fs::create_dir_all(lesson.parent().unwrap()).unwrap();
    std::fs::write(
        &lesson,
        "---\ntype: Experience\nx-ycoding-cue: \"cue\"\nx-ycoding-lesson: \"text\"\n---\n",
    )
    .unwrap();
    let run = |action: &str| {
        let result = Command::new(env!("CARGO_BIN_EXE_ycoding-runtime"))
            .args(["harness", action])
            .env_clear()
            .env("HOME", &root)
            .env("TMPDIR", &root)
            .env("XDG_CONFIG_HOME", root.join("config"))
            .env("XDG_STATE_HOME", root.join("state"))
            .env("XDG_DATA_HOME", &data)
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        String::from_utf8(result.stdout).unwrap()
    };
    let waiting = run("status");
    assert!(
        waiting.contains("repo_fixture") && waiting.contains("waiting: 1 earlier lesson files"),
        "{waiting}"
    );
    ycoding_core::harness::Ledger::new(&harness)
        .import()
        .unwrap();
    assert!(!lesson.exists());
    let imported = run("status");
    for line in [
        "lessons: 0 active, 1 candidate, 0 retired",
        "delivered: 0 matches",
        "withheld: 0 matches",
        "no claim before 30 matches in each group",
        "cost: 0 reflection requests",
        "last save: never",
        "last error: none",
    ] {
        assert!(imported.contains(line), "{line}: {imported}");
    }
    assert!(run("restore").contains("1 earlier lesson files restored"));
    assert!(lesson.is_file());
    std::fs::remove_dir_all(root).unwrap();
}
