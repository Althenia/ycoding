#![cfg(unix)]
use std::{
    path::PathBuf,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use ycoding_core::platform::{
    process::{self, Command, PipeOptions, RunOptions, RunResult},
    sandbox::{Backend, Network, Policy},
};

struct Fixture(PathBuf);

impl Fixture {
    fn new(name: &str) -> Self {
        let dir = PathBuf::from(std::env::var_os("HOME").unwrap()).join(format!(
            ".ycoding-sandbox-{name}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        Self(std::fs::canonicalize(dir).unwrap())
    }

    fn dir(&self, name: &str) -> PathBuf {
        let path = self.0.join(name);
        std::fs::create_dir_all(&path).unwrap();
        path
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn script(text: &str, args: &[&str]) -> Command {
    let mut command = Command::new(
        "/bin/sh",
        ["-c", text, "sh"].into_iter().chain(args.iter().copied()),
    );
    command.kill.force_kill_after = Some(Duration::from_secs(3));
    command
}

fn bubblewrap_base() -> Vec<String> {
    [
        "--die-with-parent",
        "--unshare-pid",
        "--ro-bind",
        "/",
        "/",
        "--dev",
        "/dev",
        "--proc",
        "/proc",
    ]
    .map(String::from)
    .to_vec()
}

#[test]
fn policy_canonicalizes_roots_and_always_adds_temp_roots() {
    let fixture = Fixture::new("policy");
    let root = fixture.dir("root");
    std::os::unix::fs::symlink(&root, fixture.0.join("link")).unwrap();
    let policy = Policy::new(
        [
            fixture.0.join("link"),
            root.clone(),
            fixture.0.join("missing"),
            PathBuf::from("relative"),
        ],
        Network::Deny,
    );
    assert_eq!(policy.network, Network::Deny);
    assert_eq!(
        policy.writable.iter().filter(|path| **path == root).count(),
        1
    );
    assert!(!policy.writable.iter().any(|path| path.ends_with("missing")));
    assert!(!policy.writable.iter().any(|path| path.ends_with("link")));
    assert!(policy.writable.iter().all(|path| path.is_absolute()));
    assert!(policy.writable.is_sorted());
    let tmpdir =
        std::fs::canonicalize(std::env::var_os("TMPDIR").unwrap_or("/tmp".into())).unwrap();
    assert!(policy.writable.contains(&tmpdir) || std::env::var_os("TMPDIR").is_none());
    assert!(
        policy
            .writable
            .contains(&std::fs::canonicalize("/tmp").unwrap())
    );
    if cfg!(target_os = "macos") {
        for path in ["/private/tmp", "/private/var/tmp", "/private/var/folders"] {
            assert!(policy.writable.contains(&PathBuf::from(path)), "{path}");
        }
        assert!(!policy.writable.contains(&PathBuf::from("/tmp")));
        assert!(!policy.writable.contains(&PathBuf::from("/var/folders")));
    }
}

#[test]
fn bubblewrap_arguments_bind_existing_roots_and_unshare_network_when_denied() {
    let fixture = Fixture::new("bwrap-args");
    let root = fixture.dir("root");
    let root_text = root.to_str().unwrap().to_string();
    let backend = Backend::Bubblewrap("/usr/bin/bwrap".into());
    let mut command = Command::new("/bin/echo", ["-n", "x"]);
    command.timeout = Duration::from_secs(9);
    command.cwd = Some(root.clone());
    let denied = backend
        .confine(
            command,
            &Policy {
                writable: vec![root.clone(), fixture.0.join("missing")],
                network: Network::Deny,
            },
        )
        .unwrap();
    assert_eq!(denied.program, "/usr/bin/bwrap");
    assert_eq!(denied.timeout, Duration::from_secs(9));
    assert_eq!(denied.cwd.as_deref(), Some(root.as_path()));
    let expected = bubblewrap_base()
        .into_iter()
        .chain(
            [
                "--unshare-net",
                "--bind",
                &root_text,
                &root_text,
                "--",
                "/bin/echo",
                "-n",
                "x",
            ]
            .map(String::from),
        )
        .collect::<Vec<_>>();
    assert_eq!(denied.args, expected);
    let allowed = backend
        .confine(
            Command::new("true", Vec::<String>::new()),
            &Policy {
                writable: vec![root.clone()],
                network: Network::Allow,
            },
        )
        .unwrap();
    let expected = bubblewrap_base()
        .into_iter()
        .chain(["--bind", &root_text, &root_text, "--", "true"].map(String::from))
        .collect::<Vec<_>>();
    assert_eq!(allowed.args, expected);
}

#[test]
fn pipelines_are_rejected_instead_of_running_their_upstream_unconfined() {
    let pipeline = script("printf x", &[]).pipe_to(script("cat", &[]), PipeOptions::default());
    let error = Backend::Seatbelt("/usr/bin/sandbox-exec".into())
        .confine(pipeline, &Policy::new([], Network::Deny))
        .unwrap_err();
    assert!(error.message.contains("pipeline"), "{}", error.message);
    assert!(error.message.contains("Full Access"), "{}", error.message);
    let error = std::io::Error::from(error);
    assert_eq!(error.kind(), std::io::ErrorKind::Unsupported);
}

#[test]
fn configured_policy_includes_workspace_git_common_ycoding_roots_and_sandbox_config() {
    use std::collections::BTreeMap;
    use ycoding_core::{
        platform::sandbox,
        resources::config::{Configuration, LoadOptions, Roots},
    };

    let fixture = Fixture::new("config-policy");
    let repo = fixture.dir("repo");
    let worktree = fixture.0.join("linked-worktree");
    let home_writable = fixture.dir("home-extra");
    let abs_writable = fixture.dir("abs-extra");
    let roots = Roots::development(&fixture.0).unwrap();
    roots.initialize().unwrap();

    let git = |dir: &std::path::Path, args: &[&str]| {
        let status = std::process::Command::new("git")
            .args(args)
            .current_dir(dir)
            .env("GIT_AUTHOR_NAME", "Test")
            .env("GIT_AUTHOR_EMAIL", "test@example.com")
            .env("GIT_COMMITTER_NAME", "Test")
            .env("GIT_COMMITTER_EMAIL", "test@example.com")
            .status()
            .unwrap();
        assert!(status.success(), "git {args:?} failed");
    };
    git(&repo, &["init", "-b", "main"]);
    std::fs::write(repo.join("README.md"), "hi\n").unwrap();
    git(&repo, &["add", "README.md"]);
    git(&repo, &["commit", "-m", "init"]);
    git(
        &repo,
        &["worktree", "add", worktree.to_str().unwrap(), "-b", "wt"],
    );
    let worktree = std::fs::canonicalize(&worktree).unwrap();
    let subdir = worktree.join("sub");
    std::fs::create_dir_all(&subdir).unwrap();

    let mut custom_roots = roots.clone();
    custom_roots.home = fixture.0.clone();
    let config = Configuration::load(LoadOptions {
        directory: subdir.clone(),
        roots: custom_roots.clone(),
        project: false,
        file: None,
        content: Some(format!(
            r#"{{"sandbox":{{"writable_paths":["{}","~/home-extra"],"network":"allow"}}}}"#,
            abs_writable.display()
        )),
        env: BTreeMap::new(),
    })
    .unwrap();
    assert!(config.diagnostics.is_empty(), "{:?}", config.diagnostics);

    let policy = sandbox::policy(&subdir, &config);
    assert_eq!(policy.network, Network::Allow);
    for expected in [
        worktree.clone(),
        std::fs::canonicalize(repo.join(".git")).unwrap(),
        std::fs::canonicalize(&custom_roots.data).unwrap(),
        std::fs::canonicalize(&custom_roots.state).unwrap(),
        std::fs::canonicalize(&custom_roots.cache).unwrap(),
        std::fs::canonicalize(&custom_roots.tmp).unwrap(),
        std::fs::canonicalize(&custom_roots.log).unwrap(),
        abs_writable,
        home_writable,
    ] {
        assert!(
            policy.writable.contains(&expected),
            "missing {} in {:?}",
            expected.display(),
            policy.writable
        );
    }

    let default_config = Configuration::load(LoadOptions {
        directory: fixture.0.clone(),
        roots,
        project: false,
        file: None,
        content: None,
        env: BTreeMap::new(),
    })
    .unwrap();
    assert_eq!(
        sandbox::policy(&fixture.0, &default_config).network,
        Network::Deny
    );
}

#[test]
fn configured_policy_honors_external_directory_allows_and_harness_homes() {
    use std::collections::BTreeMap;
    use ycoding_core::{
        platform::sandbox,
        resources::config::{Configuration, LoadOptions, Roots},
    };

    let fixture = Fixture::new("permission-policy");
    let home = std::fs::canonicalize(fixture.dir("home")).unwrap();
    let documents = home.join("Documents");
    let carved = home.join("Carved");
    let later_denied = home.join("LaterDenied");
    for directory in [
        &documents,
        &carved.join("secret"),
        &later_denied,
        &home.join("ReadOnly"),
        &home.join(".claude"),
        &home.join(".gemini"),
    ] {
        std::fs::create_dir_all(directory).unwrap();
    }
    std::fs::write(home.join(".claude.json"), "{}").unwrap();
    let absolute = fixture.dir("absolute");
    let mut roots = Roots::development(&fixture.0).unwrap();
    roots.home = home.clone();
    let rule = |action: &str, effect: &str, resource: &str| {
        format!(r#"{{"action":"{action}","effect":"{effect}","resource":"{resource}"}}"#)
    };
    let rules = [
        rule("external_directory", "allow", "~/Documents/**"),
        rule(
            "external_directory",
            "allow",
            &format!("{}/**", absolute.display()),
        ),
        rule("external_directory", "allow", "~/Carved/**"),
        rule("external_directory", "deny", "~/Carved/secret/**"),
        rule("external_directory", "allow", "~/LaterDenied/**"),
        rule("*", "deny", "~/LaterDenied/**"),
        rule("external_directory", "allow", "~/Glob*/**"),
        rule("external_directory", "allow", "relative/**"),
        rule("read", "allow", "~/ReadOnly/**"),
    ]
    .join(",");
    let config = Configuration::load(LoadOptions {
        directory: fixture.0.clone(),
        roots,
        project: false,
        file: None,
        content: Some(format!(r#"{{"permissions":[{rules}]}}"#)),
        env: BTreeMap::new(),
    })
    .unwrap();
    assert!(config.diagnostics.is_empty(), "{:?}", config.diagnostics);

    let writable = sandbox::policy(&fixture.0, &config).writable;
    for expected in [
        documents,
        absolute,
        home.join(".claude"),
        home.join(".claude.json"),
        home.join(".gemini"),
    ] {
        assert!(
            writable.contains(&expected),
            "missing {} in {writable:?}",
            expected.display()
        );
    }
    for excluded in [
        carved,
        later_denied,
        home.join("ReadOnly"),
        home.join("Glob*"),
    ] {
        assert!(
            !writable.iter().any(|path| path.starts_with(&excluded)),
            "unexpected {} in {writable:?}",
            excluded.display()
        );
    }
    assert!(!writable.iter().any(|path| path.ends_with("relative")));
}

#[test]
fn external_directory_roots_reject_overlapping_patterns_and_unsafe_paths() {
    use std::collections::BTreeMap;
    use ycoding_core::{
        platform::sandbox,
        resources::config::{Configuration, LoadOptions, Roots},
    };

    let fixture = Fixture::new("permission-overlap");
    let home = std::fs::canonicalize(fixture.dir("home")).unwrap();
    for name in ["Allowed", "Blocked", "Exact", "Escape", "Sibling"] {
        std::fs::create_dir_all(home.join(name)).unwrap();
    }
    let mut roots = Roots::development(&fixture.0).unwrap();
    roots.home = home.clone();
    let config = Configuration::load(LoadOptions {
        directory: fixture.0.clone(),
        roots,
        project: false,
        file: None,
        content: Some(
            r#"{"permissions":[
            {"action":"external_directory","effect":"allow","resource":"~/Allowed/**"},
            {"action":"external_directory","effect":"allow","resource":"~/Blocked/**"},
            {"action":"external_directory","effect":"deny","resource":"~/Blo*/secret"},
            {"action":"external_directory","effect":"allow","resource":"~/Exact"},
            {"action":"external_directory","effect":"allow","resource":"~/Sibling/../Escape/**"}
        ]}"#
            .into(),
        ),
        env: BTreeMap::new(),
    })
    .unwrap();
    assert!(config.diagnostics.is_empty(), "{:?}", config.diagnostics);
    let writable = sandbox::policy(&fixture.0, &config).writable;
    assert!(writable.contains(&home.join("Allowed")), "{writable:?}");
    for name in ["Blocked", "Exact", "Escape"] {
        assert!(!writable.contains(&home.join(name)), "{writable:?}");
    }
}

#[cfg(target_os = "macos")]
mod seatbelt {
    use super::*;
    use std::{io::Read, net::TcpListener, os::unix::net::UnixListener, path::Path};
    use ycoding_core::platform::{
        process::{ShellRoute, Termination},
        sandbox,
    };

    async fn run(policy: &Policy, command: Command) -> RunResult {
        process::run(
            sandbox::confine(command, policy).unwrap(),
            RunOptions::default(),
        )
        .await
        .unwrap()
    }

    async fn write(policy: &Policy, path: &Path) -> RunResult {
        run(
            policy,
            script("printf x > \"$1\"", &[path.to_str().unwrap()]),
        )
        .await
    }

    fn stderr(result: &RunResult) -> String {
        String::from_utf8_lossy(&result.stderr).into_owned()
    }

    #[test]
    fn detects_seatbelt() {
        assert_eq!(
            Backend::detect().unwrap(),
            Backend::Seatbelt("/usr/bin/sandbox-exec".into())
        );
    }

    #[compio::test]
    async fn writes_succeed_only_in_writable_roots_temp_roots_and_devices() {
        let fixture = Fixture::new("writes");
        let root = fixture.dir("root");
        let quoted = fixture.dir("we\"ird\\root");
        let outside = fixture.dir("outside");
        let policy = Policy::new([root.clone(), quoted.clone()], Network::Deny);

        let confined = sandbox::confine(script("true", &[]), &policy).unwrap();
        assert_eq!(confined.args[0], "-p");
        assert!(
            confined.args[1].contains(&format!(
                "(subpath \"{}/we\\\"ird\\\\root\")",
                fixture.0.display()
            )),
            "{}",
            confined.args[1]
        );

        assert_eq!(write(&policy, &root.join("a")).await.exit.code, Some(0));
        assert_eq!(std::fs::read_to_string(root.join("a")).unwrap(), "x");
        assert_eq!(write(&policy, &quoted.join("b")).await.exit.code, Some(0));
        assert_eq!(std::fs::read_to_string(quoted.join("b")).unwrap(), "x");

        let denied = write(&policy, &outside.join("c")).await;
        assert_ne!(denied.exit.code, Some(0));
        assert!(
            stderr(&denied).contains("Operation not permitted"),
            "{}",
            stderr(&denied)
        );
        assert!(!outside.join("c").exists());
        let denied = write(&policy, &fixture.0.join("sibling")).await;
        assert_ne!(denied.exit.code, Some(0));
        assert!(!fixture.0.join("sibling").exists());

        let name = format!(
            "ycoding-sandbox-{}",
            fixture.0.file_name().unwrap().to_str().unwrap()
        );
        let tmpdir = PathBuf::from(std::env::var_os("TMPDIR").unwrap()).join(&name);
        let tmp = PathBuf::from("/tmp").join(&name);
        let written = (
            write(&policy, &tmpdir).await.exit.code,
            write(&policy, &tmp).await.exit.code,
            tmpdir.exists(),
            tmp.exists(),
        );
        let _ = std::fs::remove_file(&tmpdir);
        let _ = std::fs::remove_file(&tmp);
        assert_eq!(written, (Some(0), Some(0), true, true));

        let devices = run(
            &policy,
            script(
                "printf x > /dev/null && printf y > /dev/stdout && printf z > /dev/fd/2",
                &[],
            ),
        )
        .await;
        assert_eq!(devices.exit.code, Some(0), "{}", stderr(&devices));
        assert_eq!(devices.stdout, b"y");
        assert_eq!(devices.stderr, b"z");
    }

    #[compio::test]
    async fn network_deny_allows_loopback_and_unix_sockets_but_blocks_other_hosts() {
        let fixture = Fixture::new("network");
        let policy = Policy::new([], Network::Deny);
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port().to_string();
        let loopback = run(&policy, script("exec 3<>/dev/tcp/127.0.0.1/$1", &[&port])).await;
        assert_eq!(loopback.exit.code, Some(0), "{}", stderr(&loopback));
        listener.set_nonblocking(true).unwrap();
        assert!(listener.accept().is_ok());

        let socket = fixture.0.join("s.sock");
        let unix = UnixListener::bind(&socket).unwrap();
        let accepted = std::thread::spawn(move || {
            let mut text = [0; 5];
            unix.accept().unwrap().0.read_exact(&mut text).unwrap();
            text
        });
        let mut client = script(
            "printf hello | /usr/bin/nc -U \"$1\"",
            &[socket.to_str().unwrap()],
        );
        client.stdin = process::Input::Ignore;
        let sent = run(&policy, client).await;
        assert_eq!(sent.exit.code, Some(0), "{}", stderr(&sent));
        assert_eq!(&accepted.join().unwrap(), b"hello");

        let public = run(&policy, script("exec 3<>/dev/tcp/1.1.1.1/80", &[])).await;
        assert_ne!(public.exit.code, Some(0));
        assert!(
            stderr(&public).contains("Operation not permitted"),
            "{}",
            stderr(&public)
        );
    }

    #[compio::test]
    async fn network_allow_keeps_loopback() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port().to_string();
        let policy = Policy::new([], Network::Allow);
        assert!(
            !sandbox::confine(script("true", &[]), &policy).unwrap().args[1].contains("network")
        );
        let loopback = run(&policy, script("exec 3<>/dev/tcp/127.0.0.1/$1", &[&port])).await;
        assert_eq!(loopback.exit.code, Some(0), "{}", stderr(&loopback));
        listener.set_nonblocking(true).unwrap();
        assert!(listener.accept().is_ok());
    }

    #[compio::test]
    async fn confined_command_keeps_environment_cwd_stdin_and_timeout() {
        let fixture = Fixture::new("fields");
        let root = fixture.dir("root");
        let mut command = script(
            "read x; printf '%s:%s:%s' \"$x\" \"$SANDBOX_VALUE\" \"$(pwd -P)\"",
            &[],
        );
        command.env.insert("SANDBOX_VALUE".into(), "kept".into());
        command.cwd = Some(root.clone());
        command.stdin = process::Input::Bytes(b"input\n".to_vec());
        let confined =
            sandbox::confine(command, &Policy::new([root.clone()], Network::Deny)).unwrap();
        assert_eq!(confined.program, "/usr/bin/sandbox-exec");
        assert_eq!(
            confined.args[2..],
            [
                "--",
                "/bin/sh",
                "-c",
                "read x; printf '%s:%s:%s' \"$x\" \"$SANDBOX_VALUE\" \"$(pwd -P)\"",
                "sh"
            ]
        );
        assert_eq!(
            confined.env.get("SANDBOX_VALUE").map(String::as_str),
            Some("kept")
        );
        let result = process::run(confined, RunOptions::default()).await.unwrap();
        assert_eq!(
            String::from_utf8(result.stdout).unwrap(),
            format!("input:kept:{}", root.display())
        );

        let mut sleeper = script("sleep 30", &[]);
        sleeper.timeout = Duration::from_millis(300);
        let confined = sandbox::confine(sleeper, &Policy::new([], Network::Deny)).unwrap();
        assert_eq!(confined.timeout, Duration::from_millis(300));
        let started = std::time::Instant::now();
        let exit = process::spawn(confined)
            .await
            .unwrap()
            .wait()
            .await
            .unwrap();
        assert_eq!(exit.reason, Termination::Timeout);
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    #[compio::test]
    async fn shell_route_runs_through_the_shell_inside_the_sandbox() {
        let mut command = Command::new("printf", ["%s", "routed"]);
        command.shell = Some(ShellRoute::System);
        let confined = sandbox::confine(command, &Policy::new([], Network::Deny)).unwrap();
        assert!(confined.shell.is_none());
        assert_eq!(
            confined.args[2..],
            ["--", "/bin/sh", "-c", "printf %s routed"]
        );
        let result = process::run(confined, RunOptions::default()).await.unwrap();
        assert_eq!(result.stdout, b"routed");
    }
}

#[cfg(target_os = "linux")]
mod bubblewrap {
    use super::*;
    use ycoding_core::platform::sandbox;

    async fn run(policy: &Policy, command: Command) -> RunResult {
        process::run(
            sandbox::confine(command, policy).unwrap(),
            RunOptions::default(),
        )
        .await
        .unwrap()
    }

    #[compio::test]
    async fn writes_succeed_only_in_writable_roots_and_network_is_unshared() {
        let fixture = Fixture::new("bwrap");
        let root = fixture.dir("root");
        let outside = fixture.dir("outside");
        let policy = Policy::new([root.clone()], Network::Deny);
        let inside = run(
            &policy,
            script(
                "printf x > \"$1\" && printf y > /dev/null",
                &[root.join("a").to_str().unwrap()],
            ),
        )
        .await;
        assert_eq!(
            inside.exit.code,
            Some(0),
            "{}",
            String::from_utf8_lossy(&inside.stderr)
        );
        assert_eq!(std::fs::read_to_string(root.join("a")).unwrap(), "x");
        let denied = run(
            &policy,
            script("printf x > \"$1\"", &[outside.join("c").to_str().unwrap()]),
        )
        .await;
        assert_ne!(denied.exit.code, Some(0));
        assert!(!outside.join("c").exists());
        let public = run(
            &policy,
            Command::new("/bin/bash", ["-c", "exec 3<>/dev/tcp/1.1.1.1/80"]),
        )
        .await;
        assert_ne!(public.exit.code, Some(0));
    }
}
