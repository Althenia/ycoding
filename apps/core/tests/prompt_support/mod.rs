use std::sync::Arc;
use ycoding_core::{
    coordination::{OwnerInput, Service},
    event_feed::Feed,
    resources::{
        agent, catalog::Catalog, config, domain_state::DomainState, mcp, reference, skill,
        tool_output_store,
    },
    session::{
        generate,
        instruction_assembly::{self, Context},
    },
    tools::registry::Registry,
};
use ycoding_schema::{
    DomainDecode, coordination as c, model, parse_json, session, session_scope::Scope,
};
use ycoding_store::{
    Metadata, Options as StoreOptions, Store,
    native::{self, DatabaseKind},
    project as project_tables, session as tables,
};

fn row(id: &str, parent: Option<&str>) -> tables::Session {
    tables::Session {
        id: id.into(),
        project_id: "prj_visibility".into(),
        workspace_id: None,
        parent_id: parent.map(Into::into),
        fork_session_id: None,
        fork_message_id: None,
        fork_seq: None,
        directory: "/synthetic".into(),
        path: None,
        title: id.into(),
        cost: 0.0,
        tokens_input: 0,
        tokens_output: 0,
        tokens_reasoning: 0,
        tokens_cache_read: 0,
        tokens_cache_write: 0,
        revert: None,
        permission: None,
        autonomy: None,
        autonomy_revision: 0,
        orchestration_revision: 0,
        agent: None,
        model: None,
        profile_binding: None,
        daybreak: None,
        time_created: 1,
        time_updated: 1,
        time_archived: None,
        time_active: None,
        time_pinned: None,
        time_suspended: None,
        usage_pruned_through: None,
        origin: None,
        scope: "bound".into(),
    }
}

fn id(value: &str) -> session::Id {
    session::Id::new(value).unwrap()
}

pub struct PromptWorld {
    pub store: Store,
    pub context: Context,
    _mcp: Arc<mcp::Service>,
}

pub async fn world() -> PromptWorld {
    let directory = std::env::temp_dir().canonicalize().unwrap();
    let store = Store::disposable(
        StoreOptions::core(),
        native::catalog(DatabaseKind::Core),
        Metadata::new([47; 16], 1),
    )
    .unwrap();
    store
        .submit(move |tx| {
            project_tables::ProjectTable::insert(
                tx,
                &project_tables::Project {
                    id: "prj_visibility".into(),
                    worktree: directory.to_str().unwrap().into(),
                    vcs: None,
                    name: None,
                    icon_url: None,
                    icon_url_override: None,
                    icon_color: None,
                    time_created: 1,
                    time_updated: 1,
                    time_initialized: None,
                    sandboxes: vec![],
                    commands: None,
                },
            )?;
            for (session, parent) in [
                ("ses_master", None),
                ("ses_member", None),
                ("ses_other", None),
                ("ses_scout", Some("ses_master")),
                ("ses_supervisor", Some("ses_master")),
                ("ses_grandchild", Some("ses_member")),
            ] {
                tables::SessionTable::insert(tx, &row(session, parent))?;
            }
            Ok(())
        })
        .unwrap()
        .wait()
        .unwrap();
    let feed = Feed::attach(&store.client());
    let coordination = Service::new(store.client(), feed);
    let group = coordination
        .create(c::CreateInput {
            name: "Visibility".into(),
            master_session_id: id("ses_master"),
            member_session_ids: vec![id("ses_member")],
        })
        .await
        .unwrap();
    coordination
        .set_owner(
            &group.id,
            OwnerInput {
                session_id: id("ses_member"),
                owner_session_id: Some(id("ses_supervisor")),
                reason: None,
            },
        )
        .await
        .unwrap();
    let roots = config::Roots::development(&std::env::temp_dir().join(format!(
        "project-visibility-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    )))
    .unwrap();
    let configuration = Arc::new(
        config::Configuration::load(config::LoadOptions {
            directory: roots.home.clone(),
            roots: roots.clone(),
            project: false,
            file: None,
            content: Some("{}".into()),
            env: Default::default(),
        })
        .unwrap(),
    );
    let registry = Arc::new(Registry::new(
        Arc::new(tool_output_store::Store::new(&roots)),
        Some(configuration.clone()),
        Default::default(),
        Arc::new(|a, b| a.cmp(b)),
    ));
    let mcp = Arc::new(
        mcp::Service::new(
            &[],
            "/project".into(),
            "test".into(),
            Default::default(),
            Default::default(),
        )
        .unwrap(),
    );
    let context = Context {
        system_prompt_paths: Some(generate::SystemPromptPaths {
            configuration: roots.config.clone(),
            repository: None,
        }),
        configuration,
        registry: registry.clone(),
        skills: Arc::new(tokio::sync::Mutex::new(skill::Service::new(
            &std::env::temp_dir(),
        ))),
        mcp: Arc::downgrade(&mcp),
        references: DomainState::new(reference::Service::from_infos(Vec::new())),
        coordination: coordination.clone(),
    };
    PromptWorld {
        store,
        context,
        _mcp: mcp,
    }
}

pub async fn effective_prompt(world: &PromptWorld, session: &str, agent_id: &str) -> String {
    let session_id = id(session);
    let roots = world.context.configuration.roots();
    roots.seed_user_prompts().unwrap();
    let agent = agent::builtin::catalog(roots, Scope::Bound)
        .unwrap()
        .into_iter()
        .find(|agent| agent.id == agent_id.into())
        .unwrap();
    let ceiling = world.context.ceiling(&session_id, &[]).unwrap();
    let sources = world
        .context
        .sources(vec![], &agent, &ceiling)
        .await
        .unwrap();
    let observed = ycoding_core::instructions::read(&sources).await.unwrap();
    let snapshot = world.store.client().snapshot().unwrap();
    let initial = instruction_assembly::preview(&snapshot, &session_id, &sources, observed)
        .unwrap()
        .initial;
    let selection =
        model::Ref::decode(&parse_json(r#"{"providerID":"openai","id":"gpt-5"}"#).unwrap())
            .unwrap();
    generate::system(&agent, &Catalog::default(), &selection, &[], initial)
        .iter()
        .map(|part| part.text.to_utf8().unwrap())
        .collect::<Vec<_>>()
        .join("\n\n")
}

pub fn assert_swarm(text: &str) {
    let rule = "Project coordination:\n- As Master or supervisor, assign disjoint outcomes in parallel, keep coupled work together, give each file one writer, settle cross-member decisions, and review member evidence before authorized integration while leaving execution and verification with the assigned owner.\n- As a member, act only inside your assignment and delegate within it only if your Session permits delegation.\n- Sequence shared files, refs, and build outputs. Dispatch independent work while dependencies are pending, and resume dependent work through its owner once prerequisites settle. When only background work remains, yield for its notification—never poll, sleep, or call `ycoding api session.wait`.\n- Follow configured routes, concurrency limits, Project boundaries, and approval gates.";
    assert_eq!(
        text.matches(rule).count(),
        1,
        "the shared delegation rule must appear once"
    );
    for stale in [
        "Default to full native Swarm",
        "Scale executor subagent fanout",
        "Delegation is mandatory for executable work",
        "serialize only for a real dependency, shared file, or approval",
    ] {
        assert!(!text.contains(stale), "stale guidance: {stale}");
    }
}
