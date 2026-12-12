#![cfg(unix)]

//! Antigravity catalog discovery launches `agy models` and an `agy acp` probe. A catalog read
//! arrives on whichever thread serves the client connection (the runtime main thread also
//! serves `/api/health` and every connection), so the probe must run on a `CorePool` worker
//! rather than on the reader's thread, and must survive that reader going away.

use std::{fs, os::unix::fs::PermissionsExt, path::PathBuf, time::Duration};
use ycoding_core::{exec::CorePool, tools::builtin::antigravity::CatalogSource};

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "ycoding-antigravity-isolation-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir(&path).unwrap();
        let script = include_str!("fixtures/antigravity/acp.sh").replacen(
            "if [ \"$3\" = models ]; then\n",
            "if [ \"$3\" = models ]; then\n  printf '%s\\n' listing >> \"$(dirname \"$0\")/calls\"\n  sleep 1\n",
            1,
        );
        let executable = path.join("agy");
        fs::write(&executable, script).unwrap();
        fs::set_permissions(executable, fs::Permissions::from_mode(0o700)).unwrap();
        Self(path)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn catalog_refresh_runs_on_a_pool_worker_not_the_reading_thread() {
    let pool = CorePool::new(2).unwrap();
    CorePool::install_global(pool.clone());
    let fixture = Fixture::new();
    let source = CatalogSource::new(Some(fixture.0.join("agy")), Some(fixture.0.clone()));
    let calls = fixture.0.join("calls");

    // A connection thread asks for the catalog, then goes away while discovery is running.
    let reader = source.clone();
    let probe = calls.clone();
    std::thread::spawn(move || {
        compio::runtime::Runtime::new().unwrap().block_on(async move {
            use futures_util::FutureExt;
            let began = async {
                while !probe.exists() {
                    ycoding_core::exec::sleep(Duration::from_millis(10)).await;
                }
            };
            futures_util::select_biased! {
                _ = reader.discover().fuse() => panic!("discovery settled before the reader left"),
                _ = ycoding_core::exec::timeout(Duration::from_secs(5), began).fuse() => {}
            }
        });
    })
    .join()
    .unwrap();

    let discovered = compio::runtime::Runtime::new().unwrap().block_on(async {
        ycoding_core::exec::timeout(Duration::from_secs(20), source.discover())
            .await
            .expect("catalog discovery stalled after its reader left")
    });
    assert!(discovered.is_some(), "catalog discovery failed");
    assert_eq!(
        fs::read_to_string(&calls).unwrap(),
        "listing\n",
        "discovery restarted because the first probe was bound to the reader's thread"
    );
    CorePool::clear_global();
    pool.shutdown();
}
