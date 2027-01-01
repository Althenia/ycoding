#![cfg(unix)]

use std::{
    os::unix::fs::{DirBuilderExt, PermissionsExt},
    path::{Path, PathBuf},
    sync::atomic::{AtomicUsize, Ordering},
};
use ycoding_core::{
    resources::{
        catalog::Catalog,
        credential,
        model::quota::{Endpoints, Service},
    },
    tools::builtin::antigravity::CatalogSource,
};
use ycoding_schema::{DomainDecode, location, parse_json, provider, schema::NonNegativeInt};
use ycoding_store::{Metadata, Options, Store, native};

const REPORT: &str = r#"{"status":"success","command":{"data":{"description":"Quota","groups":[{"name":"Models","buckets":[{"id":"model-week","name":"Model","window":"weekly","remaining_fraction":0.25,"reset_time":"2026-01-01T00:00:00Z"},{"id":"model-short","name":"Model","window":"5h","remaining_fraction":0.8}]}]}}}"#;

static COUNTER: AtomicUsize = AtomicUsize::new(0);

struct Fixture {
    root: PathBuf,
    bin: PathBuf,
    home: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!(
            "ycoding-agy-quota-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let bin = root.join("bin");
        let home = root.join("home");
        for directory in [&root, &bin, &home] {
            std::fs::DirBuilder::new()
                .mode(0o700)
                .create(directory)
                .unwrap();
        }
        Self { root, bin, home }
    }

    fn agy(&self, body: &str) {
        let path = self.bin.join("agy");
        let record = self.root.join("calls");
        std::fs::write(
            &path,
            format!(
                "#!/bin/sh\nprintf '%s|%s\\n' \"$*\" \"$(pwd -P)\" >> '{}'\n/usr/bin/env | /usr/bin/cut -d= -f1 > '{}'\n{body}\n",
                record.display(),
                self.root.join("env").display(),
            ),
        )
        .unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
    }

    fn source(&self) -> CatalogSource {
        CatalogSource::local(self.bin.clone().into_os_string(), Some(self.home.clone()))
    }

    fn calls(&self) -> Vec<String> {
        std::fs::read_to_string(self.root.join("calls"))
            .map(|text| text.lines().map(str::to_owned).collect())
            .unwrap_or_default()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn store() -> Store {
    Store::disposable(
        Options::core(),
        native::catalog(native::DatabaseKind::Core),
        Metadata::new([41; 16], 1),
    )
    .unwrap()
}

fn service(store: &Store, source: CatalogSource) -> Service {
    Service::new(
        credential::Service::new(store.client()),
        Endpoints::default(),
    )
    .unwrap()
    .with_antigravity(source)
}

fn antigravity() -> provider::Id {
    provider::Id("antigravity".into())
}

fn canonical(path: &Path) -> String {
    path.canonicalize().unwrap().display().to_string()
}

#[compio::test]
async fn cli_usage_runs_exact_argv_in_scoped_environment_and_normalizes_windows() {
    let fixture = Fixture::new();
    fixture.agy(&format!("printf '%s' '{REPORT}'"));
    let store = store();
    let service = service(&store, fixture.source());
    let snapshots = service.list(&[antigravity()], false, 100).await;
    assert_eq!(snapshots.len(), 1);
    let snapshot = &snapshots[0];
    assert_eq!(snapshot.provider_id, antigravity());
    assert_eq!(snapshot.status, "available".into());
    assert_eq!(snapshot.source, "local_client_rpc".into());
    assert_eq!(snapshot.stability, "client_contract".into());
    assert_eq!(snapshot.profile, None);
    assert_eq!(snapshot.windows.len(), 2);
    assert_eq!(snapshot.windows[0].id, "antigravity-model-week".into());
    assert_eq!(snapshot.windows[0].label, "Model · weekly".into());
    assert_eq!(snapshot.windows[0].remaining, Some(25.0));
    assert_eq!(snapshot.windows[1].period_seconds.unwrap().get(), 18_000);
    assert_eq!(
        fixture.calls(),
        [format!("usage --json|{}", canonical(&fixture.home))]
    );
    let allowed = [
        "HOME",
        "USERPROFILE",
        "APPDATA",
        "LOCALAPPDATA",
        "SYSTEMROOT",
        "USER",
        "LOGNAME",
        "PATH",
        "LANG",
        "LC_ALL",
        "TMPDIR",
        "TMP",
        "TEMP",
        "XDG_CONFIG_HOME",
        "XDG_STATE_HOME",
        "XDG_DATA_HOME",
        "XDG_CACHE_HOME",
        "XDG_RUNTIME_DIR",
        "PWD",
        "SHLVL",
        "_",
        "OLDPWD",
    ];
    let environment = std::fs::read_to_string(fixture.root.join("env")).unwrap();
    for key in environment.lines() {
        assert!(allowed.contains(&key), "unscoped environment key {key}");
    }
    let cached = service.list(&[antigravity()], false, 300_099).await;
    assert_eq!(cached[0].windows.len(), 2);
    assert_eq!(fixture.calls().len(), 1);
    let next = service.list(&[antigravity()], false, 300_100).await;
    assert_eq!(next[0].updated_at.get(), 300_100);
    assert_eq!(fixture.calls().len(), 2);
    service.shutdown().await.unwrap();
}

#[compio::test]
async fn cli_failures_are_explicit_and_never_report_zero() {
    let store = store();
    let missing = Fixture::new();
    let service = service(&store, missing.source());
    let snapshot = service.list(&[antigravity()], false, 100).await.remove(0);
    assert_eq!(snapshot.status, "unsupported".into());
    assert_eq!(
        snapshot.message,
        Some("The Antigravity CLI is unavailable".into())
    );
    assert!(snapshot.windows.is_empty());
    service.shutdown().await.unwrap();

    for (body, status, message) in [
        (
            "printf '%s\\n' 'You are not logged into Antigravity.' >&2; exit 1",
            "unauthorized",
            "Sign in with the Antigravity CLI to read usage",
        ),
        (
            "printf 'secret-diagnostic' >&2; exit 3",
            "error",
            "Provider usage refresh failed",
        ),
        (
            "printf '%s' '{\"status\":\"error\",\"command\":{}}'",
            "error",
            "Provider usage refresh failed",
        ),
        (
            "/usr/bin/head -c 200000 /dev/zero",
            "error",
            "Provider usage refresh failed",
        ),
    ] {
        let fixture = Fixture::new();
        fixture.agy(body);
        let service = self::service(&store, fixture.source());
        let snapshot = service.list(&[antigravity()], false, 100).await.remove(0);
        assert_eq!(snapshot.status, status.into(), "{body}");
        assert_eq!(snapshot.message, Some(message.into()));
        assert_eq!(snapshot.source, "local_client_rpc".into());
        assert!(snapshot.windows.is_empty());
        service.shutdown().await.unwrap();
    }
}

#[compio::test]
async fn failed_refresh_keeps_last_good_snapshot_as_stale() {
    let fixture = Fixture::new();
    fixture.agy(&format!("printf '%s' '{REPORT}'"));
    let store = store();
    let service = service(&store, fixture.source());
    let fresh = service.list(&[antigravity()], false, 100).await.remove(0);
    assert_eq!(fresh.status, "available".into());
    fixture.agy("exit 1");
    let stale = service.list(&[antigravity()], true, 200).await.remove(0);
    assert_eq!(stale.status, "stale".into());
    assert_eq!(stale.windows, fresh.windows);
    assert_eq!(fixture.calls().len(), 2);
    service.shutdown().await.unwrap();
}

#[compio::test]
async fn disabled_and_denied_providers_never_spawn_the_cli() {
    let fixture = Fixture::new();
    fixture.agy(&format!("printf '%s' '{REPORT}'"));
    let store = store();
    let service = service(&store, fixture.source());
    let mut disabled = Catalog::new(Vec::new());
    disabled.set_disabled(&antigravity(), true);
    let mut denied = Catalog::default();
    denied.set_denied(antigravity(), true);
    for catalog in [disabled, denied] {
        let snapshot = service
            .for_catalog(&catalog)
            .list(&[antigravity()], true, 100)
            .await
            .remove(0);
        assert_eq!(snapshot.status, "unsupported".into());
        assert_ne!(snapshot.source, "local_client_rpc".into());
    }
    assert!(fixture.calls().is_empty());
    let acp = service
        .for_catalog(&Catalog::default())
        .list(&[antigravity()], false, 100)
        .await
        .remove(0);
    assert_eq!(acp.status, "available".into());
    assert_eq!(fixture.calls().len(), 1);
    service.shutdown().await.unwrap();
}

#[compio::test]
async fn publication_serves_cli_snapshot_as_primary_without_read_time_spawn() {
    let fixture = Fixture::new();
    fixture.agy(&format!("printf '%s' '{REPORT}'"));
    let store = store();
    let service = service(&store, fixture.source());
    let views = ycoding_core::usage_view::Service::new(
        ycoding_core::session::store::Service::new(store.client()),
        None,
    );
    let location =
        location::Ref::decode(&parse_json(r#"{"directory":"/synthetic"}"#).unwrap()).unwrap();
    assert!(service.read_prepared(&location, 3).unwrap().is_none());
    assert!(fixture.calls().is_empty());
    assert!(
        service
            .publish(
                &views,
                &location,
                3,
                &[antigravity()],
                NonNegativeInt::new(1_000).unwrap()
            )
            .await
            .unwrap()
    );
    let publication = service.read_prepared(&location, 3).unwrap().unwrap();
    let primary = &publication.providers[publication.primary[&antigravity()]];
    assert_eq!(primary.status, "available".into());
    assert_eq!(primary.source, "local_client_rpc".into());
    assert_eq!(primary.windows.len(), 2);
    assert_eq!(
        publication
            .providers
            .iter()
            .filter(|snapshot| snapshot.provider_id == antigravity())
            .count(),
        1
    );
    for _ in 0..3 {
        service.read_prepared(&location, 3).unwrap();
    }
    assert_eq!(fixture.calls().len(), 1);
    service.shutdown().await.unwrap();
}
