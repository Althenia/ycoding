use std::{
    fs,
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering},
};
use ycoding_core::harness::{
    Component, Edit, Error, FileVersions, Op, Origin, Version, VersionId, Versions, rules,
    store::encode,
};

struct StoreDir(PathBuf);

impl StoreDir {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "ycoding-harness-store-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn open(&self) -> FileVersions {
        FileVersions::new(&self.0)
    }

    fn version_path(&self, id: &VersionId) -> PathBuf {
        self.0.join("versions").join(format!("{}.json", id.0))
    }
}

impl Drop for StoreDir {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

fn child_version(parent: &Version, key: &str) -> Version {
    let edits = vec![Edit {
        component: Component::SystemPrompt,
        key: key.into(),
        op: Op::Set("Synthetic guidance".into()),
        origin: Origin::General,
        rationale: "Store round trip".into(),
    }];
    let harness = rules::apply(&parent.harness, &edits);
    Version {
        id: rules::identify(Some(&parent.id), &harness),
        parent: Some(parent.id.clone()),
        harness,
        edits,
        created_at: 42,
        task: Some("synthetic-task".into()),
    }
}

async fn publish_child(store: &FileVersions, parent: &Version, key: &str) -> Version {
    let child = child_version(parent, key);
    store.publish(child.clone(), &parent.id).await.unwrap();
    child
}

async fn assert_reopen_rejects(dir: &StoreDir, id: &VersionId) {
    let reopened = dir.open();
    let read = reopened.get(id).await;
    let current = reopened.current().await;
    assert!(matches!(read, Err(Error::Invalid(_))), "get: {read:?}");
    assert!(
        matches!(current, Err(Error::Invalid(_))),
        "current: {current:?}"
    );
}

#[tokio::test]
async fn reopens_valid_canonical_versions_and_rolls_back() {
    let dir = StoreDir::new();
    let genesis = rules::genesis();
    let (first, second) = {
        let store = dir.open();
        assert_eq!(store.current().await.unwrap(), genesis);
        let first = publish_child(&store, &genesis, "a").await;
        let second = publish_child(&store, &first, "b").await;
        (first, second)
    };

    let mut reordered = second.clone();
    reordered
        .harness
        .items
        .get_mut(&Component::SystemPrompt)
        .unwrap()
        .reverse();
    fs::write(dir.version_path(&second.id), encode(&reordered)).unwrap();

    let reopened = dir.open();
    assert_eq!(reopened.current().await.unwrap(), second);
    assert_eq!(reopened.get(&first.id).await.unwrap(), Some(first.clone()));
    reopened.publish(first.clone(), &second.id).await.unwrap();
    assert_eq!(dir.open().current().await.unwrap(), first);
    assert_eq!(reopened.get(&second.id).await.unwrap(), Some(second));
    reopened.publish(genesis.clone(), &first.id).await.unwrap();
    assert_eq!(dir.open().current().await.unwrap(), genesis);
}

#[tokio::test]
async fn rejects_a_valid_snapshot_under_the_wrong_id() {
    let dir = StoreDir::new();
    let (first, second) = {
        let store = dir.open();
        let first = publish_child(&store, &rules::genesis(), "a").await;
        let second = publish_child(&store, &first, "b").await;
        (first, second)
    };

    fs::copy(dir.version_path(&first.id), dir.version_path(&second.id)).unwrap();
    assert_reopen_rejects(&dir, &second.id).await;
}

#[tokio::test]
async fn rejects_a_modified_harness_with_the_original_id() {
    let dir = StoreDir::new();
    let mut child = publish_child(&dir.open(), &rules::genesis(), "a").await;
    child.harness.items.clear();

    fs::write(dir.version_path(&child.id), encode(&child)).unwrap();
    assert_reopen_rejects(&dir, &child.id).await;
}

#[tokio::test]
async fn rejects_a_modified_parent_with_the_original_id() {
    let dir = StoreDir::new();
    let genesis = rules::genesis();
    let mut child = {
        let store = dir.open();
        let first = publish_child(&store, &genesis, "a").await;
        publish_child(&store, &first, "b").await
    };
    child.parent = Some(genesis.id);

    fs::write(dir.version_path(&child.id), encode(&child)).unwrap();
    assert_reopen_rejects(&dir, &child.id).await;
}

#[tokio::test]
async fn rejects_malformed_snapshot_json() {
    let dir = StoreDir::new();
    let child = publish_child(&dir.open(), &rules::genesis(), "a").await;

    fs::write(dir.version_path(&child.id), "{").unwrap();
    assert_reopen_rejects(&dir, &child.id).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn concurrent_publishes_share_one_persisted_cas() {
    let dir = StoreDir::new();
    let first = dir.open();
    let second = dir.open();
    let genesis = rules::genesis();
    let a = child_version(&genesis, "a");
    let b = child_version(&genesis, "b");

    let absent = dir.0.join("absent");
    let empty = FileVersions::new(&absent);
    assert_eq!(empty.current().await.unwrap(), genesis);
    assert_eq!(empty.get(&a.id).await.unwrap(), None);
    assert!(!absent.exists());

    let start = std::sync::Arc::new(tokio::sync::Barrier::new(2));
    let publish = |store: FileVersions, version: Version| {
        let start = start.clone();
        let expected = genesis.id.clone();
        tokio::spawn(async move {
            start.wait().await;
            store.publish(version, &expected).await
        })
    };
    let (a_result, b_result) = tokio::join!(publish(first, a.clone()), publish(second, b.clone()));
    let (winner, loser) = match (a_result.unwrap(), b_result.unwrap()) {
        (Ok(()), Err(Error::Conflict(_))) => (a, b),
        (Err(Error::Conflict(_)), Ok(())) => (b, a),
        results => panic!("expected one publication and one conflict, got {results:?}"),
    };

    let reopened = dir.open();
    assert!(dir.0.join("publish.lock").is_file());
    assert_eq!(reopened.current().await.unwrap(), winner);
    assert_eq!(reopened.get(&loser.id).await.unwrap(), None);
}
