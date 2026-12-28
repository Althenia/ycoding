#[path = "support/launcher.rs"]
pub mod launcher;
mod support;

use launcher::{Directory, Runtime, string};
use prost::Message;
use std::{
    fs,
    io::Read,
    path::{Path, PathBuf},
    process::Command,
};
use ycoding_core::ycoding_schema::{JsonValue, parse_json};
use ycoding_protocol::v5;

fn isolated(directory: &Directory, program: &Path) -> Command {
    let mut command = Command::new(program);
    command.env_clear();
    if let Some(path) = std::env::var_os("PATH") {
        command.env("PATH", path);
    }
    for (key, value) in directory.command("unused", "local").get_envs() {
        if let Some(value) = value {
            command.env(key, value);
        }
    }
    command
        .env_remove("YCODING_VERSION")
        .current_dir(&directory.0);
    command
}

fn assert_same_runtime(installed: &Path, release: &Path) {
    let mut installed = fs::File::open(installed).unwrap();
    let mut release = fs::File::open(release).unwrap();
    let mut remaining = release.metadata().unwrap().len();
    assert_eq!(installed.metadata().unwrap().len(), remaining);
    let mut actual = [0; 16384];
    let mut expected = [0; 16384];
    while remaining > 0 {
        let n = remaining.min(actual.len() as u64) as usize;
        installed.read_exact(&mut actual[..n]).unwrap();
        release.read_exact(&mut expected[..n]).unwrap();
        assert!(
            actual[..n] == expected[..n],
            "runtime differs with {remaining} bytes left"
        );
        remaining -= n as u64;
    }
}

fn runtimes(root: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for entry in fs::read_dir(root).unwrap() {
        let entry = entry.unwrap();
        if entry.file_type().unwrap().is_dir() {
            found.extend(runtimes(&entry.path()));
        } else if entry.file_name() == "ycoding-runtime" {
            found.push(entry.path());
        }
    }
    found
}

#[compio::test]
#[ignore = "requires YCODING_TEST_PACKAGED_CLI and YCODING_TEST_RELEASE_RUNTIME from a fresh native build"]
async fn packaged_sibling_runtime_is_exact_authenticated_and_corruption_is_refused() {
    let directory = Directory::new();
    let packaged = PathBuf::from(std::env::var_os("YCODING_TEST_PACKAGED_CLI").unwrap());
    let reference = PathBuf::from(std::env::var_os("YCODING_TEST_RELEASE_RUNTIME").unwrap());
    let cli = directory.0.join("ycoding");
    let sibling = directory.0.join("ycoding-runtime");
    let shipped = packaged
        .canonicalize()
        .unwrap()
        .with_file_name("ycoding-runtime");
    assert!(shipped.symlink_metadata().unwrap().is_file());
    fs::create_dir(directory.0.join("tmp")).unwrap();
    fs::copy(&packaged, &cli).unwrap();
    let standalone = || {
        isolated(&directory, &cli)
            .args(["api", "--standalone", "health.get"])
            .output()
            .unwrap()
    };
    let missing = standalone();
    assert!(!missing.status.success());
    assert!(missing.stdout.is_empty());
    assert!(
        String::from_utf8_lossy(&missing.stderr)
            .contains("sibling ycoding-runtime executable is missing")
    );
    assert!(runtimes(&directory.0).is_empty());
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&shipped, &sibling).unwrap();
        let linked = standalone();
        assert!(!linked.status.success());
        assert!(linked.stdout.is_empty());
        assert!(
            String::from_utf8_lossy(&linked.stderr)
                .contains("sibling ycoding-runtime executable is missing")
        );
        assert_eq!(fs::read_link(&sibling).unwrap(), shipped);
        fs::remove_file(&sibling).unwrap();
    }
    fs::copy(&shipped, &sibling).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(&sibling).unwrap().permissions().mode() & 0o777,
            0o755
        );
    }
    let result = standalone();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let status = parse_json(std::str::from_utf8(&result.stdout).unwrap()).unwrap();
    let JsonValue::Object(fields) = &status else {
        panic!("expected health object")
    };
    assert_eq!(fields.get(&"healthy".into()), Some(&JsonValue::Bool(true)));
    let version = string(&status, "version");
    assert!(!version.is_empty());
    let mut command = isolated(&directory, &sibling);
    command.env("YCODING_PASSWORD", "packaged-synthetic-password");
    let mut runtime = Runtime::spawn(command, &["serve", "--stdio", "--port", "0"]);
    let ready = parse_json(&runtime.ready()).unwrap();
    let url = string(&ready, "url");
    let address = url.strip_prefix("http://").unwrap().parse().unwrap();
    assert!(matches!(
        support::Client::open(address, &[]).await,
        Err(401)
    ));
    let mut client = support::Client::open(
        address,
        &[(
            "Authorization",
            "Basic eWNvZGluZzpwYWNrYWdlZC1zeW50aGV0aWMtcGFzc3dvcmQ=".into(),
        )],
    )
    .await
    .unwrap();
    let health: v5::HealthGetResult = support::success(
        client
            .call(
                "health.get",
                v5::Scope {
                    target: Some(v5::scope::Target::Machine(v5::Empty {})),
                },
                v5::HealthGetRequest {}.encode_to_vec(),
            )
            .await,
    );
    assert!(health.data.healthy);
    assert_eq!(health.data.pid, u64::from(runtime.child.id()));
    assert_eq!(support::units(&health.data.version), version);
    drop(client);
    drop(runtime.child.stdin.take());
    assert!(runtime.wait().success());
    assert_eq!(
        runtimes(&directory.0).as_slice(),
        std::slice::from_ref(&sibling)
    );
    assert_same_runtime(&sibling, &reference);
    let corrupt = b"\0corrupt private test payload";
    fs::write(&sibling, corrupt).unwrap();
    let output = standalone();
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(
        error.contains("before readiness") || error.contains("Exec format error"),
        "{error}"
    );
    assert_eq!(fs::read(&sibling).unwrap(), corrupt);
    assert_eq!(runtimes(&directory.0), [sibling]);
}
