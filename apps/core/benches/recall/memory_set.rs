use super::policy_fixture;
use std::{fs, path::Path, sync::Arc};
use ycoding_core::{
    resources::memory::{Limits, Options, Repository, Scope, Service},
    session::recall::Context,
};
use ycoding_schema::{DomainDecode, parse_json, permission};

pub struct MemorySet {
    pub recall: Context,
    pub session: ycoding_schema::session_id::SessionId,
    pub _policy: policy_fixture::Fixture,
}

pub async fn build(root: &Path, documents: &[(String, String)]) -> MemorySet {
    let root = fs::canonicalize(root).expect("scratch");
    let git = root.join(".git");
    fs::create_dir_all(&git).expect("repository");
    let service = Arc::new(
        Service::new(Options {
            home: root.clone(),
            data: root.join("data"),
            directory: root.clone(),
            repository: Some(Repository {
                directory: root.clone(),
                common_directory: git,
                worktrees: vec![root.clone()],
            }),
            limits: Limits::default(),
        })
        .expect("memory"),
    );
    for (id, content) in documents {
        service
            .write(Scope::Repository, id, content, None, false)
            .await
            .expect("concept");
    }
    let policy = policy_fixture::Fixture::default();
    let session = policy.session("ses_bench", None, 0, false, None);
    *policy.rules.lock().unwrap() = permission::Ruleset::decode(
        &parse_json(r#"[{"action":"memory","resource":"*","effect":"allow"},{"action":"memory_read","resource":"*","effect":"allow"}]"#).unwrap(),
    )
    .unwrap();
    MemorySet {
        recall: Context {
            memory: service,
            permissions: policy.permissions(),
            ranking: None,
        },
        session,
        _policy: policy,
    }
}
