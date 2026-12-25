#[path = "../../core/tests/report_support/prepared.rs"]
mod prepared_support;
#[path = "../../core/tests/report_support/mod.rs"]
mod report_support;

use std::{
    ops::Bound,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};
use ycoding_core::{
    session::{
        store::Service,
        usage_read::{Pricing, PricingRef, prepared_or_request},
    },
    usage_view::PricingReader,
    ycoding_schema::{
        DomainDecode, DomainEncode, JsonValue, LosslessString, model, parse_json, provider,
        provider_request::{Selection, Summary},
        session,
    },
    ycoding_store::{
        KeyPart, Metadata, Options, Store,
        analytics::PresentationChange,
        native,
        project::{Project, ProjectTable},
        resources::{Request, RequestTable, UsageAnalyticsRequest, UsageAnalyticsRequestTable},
        session::{Document, Session, SessionTable},
        tuple_key,
        usage_cells::{self, CellTable, SESSION_TOTAL_SPAN},
    },
};

struct Fixture {
    _reports: report_support::Reports,
    store: Store,
    service: Service,
    views: ycoding_core::usage_view::Service,
    pricing: Arc<Mutex<Option<PricingReader>>>,
    queued: Arc<AtomicUsize>,
}

impl Fixture {
    fn new(sessions: &[(&str, Option<&str>)]) -> Self {
        let store = Store::disposable(
            Options::core(),
            native::catalog(native::DatabaseKind::Core),
            Metadata::new([93; 16], 1),
        )
        .unwrap();
        let sessions = sessions
            .iter()
            .map(|(id, parent)| ((*id).to_owned(), parent.map(str::to_owned)))
            .collect::<Vec<_>>();
        store
            .submit(move |tx| {
                ProjectTable::insert(
                    tx,
                    &Project {
                        id: "prj_one".into(),
                        worktree: "/project".into(),
                        vcs: None,
                        name: None,
                        icon_url: None,
                        icon_url_override: None,
                        icon_color: None,
                        time_created: 1,
                        time_updated: 1,
                        time_initialized: None,
                        sandboxes: Vec::new(),
                        commands: None,
                    },
                )?;
                sessions
                    .iter()
                    .try_for_each(|(id, parent)| SessionTable::insert(tx, &record(id, parent)))
            })
            .unwrap()
            .wait()
            .unwrap();
        let service = Service::new(store.client());
        let reports = report_support::start(store.client());
        let pricing = Arc::new(Mutex::new(None::<PricingReader>));
        let current = pricing.clone();
        let views = ycoding_core::usage_view::Service::new(
            service.clone(),
            Some(Arc::new(move |reference| {
                let reader = current.lock().unwrap().clone();
                reader.map_or(Ok(None), |reader| reader(reference))
            })),
        );
        let queued = Arc::new(AtomicUsize::new(0));
        let observed = queued.clone();
        store
            .client()
            .analytics()
            .unwrap()
            .observe_presentations(move |change| {
                if matches!(change, PresentationChange::Queued) {
                    observed.fetch_add(1, Ordering::SeqCst);
                }
            })
            .detach();
        Self {
            _reports: reports,
            store,
            service,
            views,
            pricing,
            queued,
        }
    }

    fn write(&self, rows: Vec<Request>) {
        self.store
            .submit(move |tx| {
                rows.iter().try_for_each(|row| {
                    RequestTable::insert(tx, row)?;
                    let session = tx
                        .get::<SessionTable>(&tuple_key(&[KeyPart::String(&row.session_id)]))?
                        .unwrap();
                    UsageAnalyticsRequestTable::insert(
                        tx,
                        &UsageAnalyticsRequest {
                            id: row.id.clone(),
                            session_id: row.session_id.clone(),
                            project_id: session.project_id,
                            directory: session.directory,
                            workspace_id: session.workspace_id,
                            session_updated: session.time_updated,
                            agent: row.agent.clone(),
                            source: row.source.clone(),
                            model: row.model.clone(),
                            usage_anchor: None,
                            task_path: Document::new(parse_json("[]").unwrap())?,
                            request: row.request,
                            attempts: row.attempts,
                            continuation: row.continuation.clone(),
                            invalidation: row.invalidation.clone(),
                            prompt_cache_key: row.prompt_cache_key.clone(),
                            usage_reported: Some(1),
                            cache_read_reported: row.cache_read_reported,
                            cache_write_reported: row.cache_write_reported,
                            tokens: row.tokens.clone(),
                            cost: row.cost,
                            timing: row.timing.clone(),
                            time_created: row.time_created,
                            outcome: None,
                        },
                    )
                })
            })
            .unwrap()
            .wait()
            .unwrap();
    }

    fn consume(&self) {
        while usage_cells::consume(&self.store.client())
            .unwrap()
            .position
            .behind()
            > 0
        {}
    }

    fn publish(&self) {
        prepared_support::publish(&self.store.client(), &self.views);
    }

    fn own(&self, session: &str) -> Summary {
        let id = id(session);
        prepared_or_request(&self.service, Some(&id), None, None, || {
            self.service.usage(&id, None)
        })
        .unwrap()
        .unwrap_or_else(|reason| panic!("{session} own summary unavailable: {reason}"))
    }

    fn queued(&self) -> usize {
        self.queued.load(Ordering::SeqCst)
    }

    fn total_cells(&self) -> usize {
        let start = tuple_key(&[
            KeyPart::String(&"session".into()),
            KeyPart::I64(SESSION_TOTAL_SPAN),
        ]);
        let end = tuple_key(&[KeyPart::String(&"session".into()), KeyPart::I64(1)]);
        self.store
            .snapshot()
            .unwrap()
            .scan::<CellTable>(
                Bound::Included(start.as_slice()),
                Bound::Excluded(end.as_slice()),
                usize::MAX,
            )
            .unwrap()
            .len()
    }
}

fn id(value: &str) -> session::Id {
    session::Id::new(value).unwrap()
}

fn record(id: &str, parent: &Option<String>) -> Session {
    Session {
        id: id.into(),
        project_id: "prj_one".into(),
        workspace_id: None,
        parent_id: parent.as_deref().map(Into::into),
        fork_session_id: None,
        fork_message_id: None,
        fork_seq: None,
        directory: "/project".into(),
        path: None,
        title: "Synthetic".into(),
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
        time_removed: None,
        time_active: None,
        time_pinned: None,
        time_suspended: None,
        usage_pruned_through: None,
        origin: None,
        scope: "bound".into(),
    }
}

struct Spec {
    session: String,
    id: String,
    number: i64,
    model: &'static str,
    profile: Option<&'static str>,
    source: &'static str,
    attempts: i64,
    cost: Option<f64>,
    input: i64,
    time: i64,
    invalidation: &'static str,
}

impl Spec {
    fn new(session: &str, id: &str, number: i64, time: i64) -> Self {
        Self {
            session: session.into(),
            id: id.into(),
            number,
            model: "gpt",
            profile: None,
            source: "step",
            attempts: 1,
            cost: Some(0.5),
            input: 10,
            time,
            invalidation: "first-request",
        }
    }

    fn row(&self) -> Request {
        Request {
            id: self.id.as_str().into(),
            session_id: self.session.as_str().into(),
            input_id: None,
            assistant_message_id: None,
            connection_identity_digest: None,
            source: self.source.into(),
            agent: "build".into(),
            model: Document::from_domain(&model::Ref {
                id: self.model.into(),
                provider_id: provider::Id("openai".into()),
                variant: None,
                profile: self
                    .profile
                    .map(|profile| model::ProfileName(profile.into())),
            })
            .unwrap(),
            route_id: "test".into(),
            prompt_cache_key: format!("ns{:06}", self.number).as_str().into(),
            system_digest: "system".into(),
            tool_digest: "tools".into(),
            request: self.number,
            attempts: self.attempts,
            invalidation: self.invalidation.into(),
            continuation: "full".into(),
            usage_reported: Some(1),
            cache_read_reported: Some(1),
            cache_write_reported: None,
            timing: None,
            cost: self.cost,
            tokens: Document::new(
                parse_json(&format!(
                    r#"{{"input":{},"output":4,"reasoning":0,"cache":{{"read":2,"write":0}}}}"#,
                    self.input
                ))
                .unwrap(),
            )
            .unwrap(),
            time_created: self.time,
            usage_anchor: None,
            outcome: Some("completed".into()),
        }
    }
}

fn at<'a>(value: &'a JsonValue, path: &str) -> &'a JsonValue {
    path.split('.').fold(value, |value, part| match value {
        JsonValue::Array(items) => &items[part.parse::<usize>().unwrap()],
        JsonValue::Object(object) => object
            .get(&part.into())
            .unwrap_or_else(|| panic!("missing {part} in {path}")),
        _ => panic!("cannot descend into {part} in {path}"),
    })
}

fn without_scope(summary: &Summary) -> JsonValue {
    Summary {
        scope: None,
        ..summary.clone()
    }
    .encode()
}

#[test]
fn every_session_serves_its_own_summary_from_incremental_totals_without_preparation() {
    const SESSIONS: usize = 12;
    let names = (0..SESSIONS)
        .map(|index| format!("ses_usage_{index:02}"))
        .collect::<Vec<_>>();
    let fixture = Fixture::new(
        &names
            .iter()
            .map(|name| (name.as_str(), None))
            .collect::<Vec<_>>(),
    );
    let mut rows = Vec::new();
    for (index, name) in names.iter().enumerate() {
        for request in 0..3_i64 {
            let mut spec = Spec::new(
                name,
                &format!("prq_{index:02}_{request}"),
                request + 1,
                (index as i64) * 86_400_000 + request * 3_600_000,
            );
            if request == 2 {
                spec.model = "other";
                spec.attempts = 2;
            }
            rows.push(spec.row());
        }
    }
    fixture.write(rows);
    fixture.publish();
    let baseline = fixture.queued();

    for name in &names {
        let summary = fixture.own(name);
        let encoded = summary.encode();
        assert_eq!(
            summary.scope.as_ref().map(|scope| scope.0.clone()),
            Some("session".into())
        );
        assert_eq!(summary.logical.get(), 3, "{name}");
        assert_eq!(summary.physical.get(), 4, "{name}");
        assert_eq!(summary.tokens.input.get(), 30.0, "{name}");
        assert_eq!(summary.cost.as_ref().map(|cost| cost.get()), Some(1.5));
        assert_eq!(summary.models.as_ref().map(Vec::len), Some(2), "{name}");
        assert_eq!(
            at(&encoded, "latestNamespace"),
            &JsonValue::String(LosslessString::from("ns000003")),
            "{name} latest diagnostics follow the newest request"
        );
    }
    assert_eq!(
        fixture.queued(),
        baseline,
        "own-Session reads never queue presentation work, regardless of recency"
    );
    assert_eq!(
        fixture.total_cells(),
        SESSIONS * 2,
        "one compact total per Session and model, not per request or bucket"
    );

    let oldest = &names[0];
    fixture.write(vec![
        Spec::new(oldest, "prq_late", 4, 999 * 86_400_000).row(),
    ]);
    fixture.consume();
    let refreshed = fixture.own(oldest);
    assert_eq!(
        (refreshed.logical.get(), refreshed.tokens.input.get()),
        (4, 40.0),
        "an idle old Session reflects a new request as soon as the consumer advances"
    );
    assert_eq!(fixture.queued(), baseline);
    assert_eq!(fixture.total_cells(), SESSIONS * 2);

    let idle = fixture.own(&names[1]);
    assert_eq!(idle.logical.get(), 3);
    let missing = fixture.service.usage(&id("ses_missing"), None);
    assert!(matches!(
        missing,
        Err(ycoding_core::ycoding_store::Error::Domain {
            kind: "not_found",
            ..
        })
    ));
}

#[test]
fn own_summary_matches_backend_aggregation_models_latest_and_incomplete_cost() {
    let fixture = Fixture::new(&[("ses_only", None)]);
    *fixture.pricing.lock().unwrap() = Some(Arc::new(|reference: &PricingRef| {
        Ok(
            (reference.model.as_str() == Some("catalog")).then(|| Pricing {
                provider: vec![
                    model::Cost::decode(
                        &parse_json(r#"{"input":2,"output":6,"cache":{"read":0.5,"write":2.5}}"#)
                            .unwrap(),
                    )
                    .unwrap(),
                ],
                router: Vec::new(),
            }),
        )
    }));
    fixture.views.invalidate();
    let mut rows = Vec::new();
    for (index, (model, profile, cost, source)) in [
        ("gpt", None, Some(0.25), "step"),
        ("gpt", Some("work"), Some(0.75), "step"),
        ("catalog", None, None, "step"),
        ("catalog", None, None, "title"),
        ("unpriced", None, None, "step"),
    ]
    .into_iter()
    .enumerate()
    {
        let mut spec = Spec::new(
            "ses_only",
            &format!("prq_parity_{index}"),
            index as i64 + 1,
            1_789_000_000_000 + index as i64 * 1_000_000,
        );
        spec.model = model;
        spec.profile = profile;
        spec.cost = cost;
        spec.source = source;
        spec.input = 1_000_000;
        spec.invalidation = if index == 4 {
            "tool-prefix-changed"
        } else {
            "first-request"
        };
        rows.push(spec.row());
    }
    fixture.write(rows);
    fixture.publish();

    let own = fixture.own("ses_only");
    let backend = fixture.service.usage_all().unwrap();
    assert_eq!(
        backend.scope.as_ref().map(|scope| scope.0.clone()),
        Some("backend".into())
    );
    assert_eq!(
        without_scope(&own),
        without_scope(&backend),
        "own totals, model and profile grouping, physical requests, catalog pricing and latest diagnostics match the authoritative aggregation"
    );
    let encoded = own.encode();
    assert_eq!(own.helpers.get(), 1);
    assert_eq!(own.models.as_ref().map(Vec::len), Some(4));
    assert_eq!(
        at(&encoded, "latestInvalidation"),
        &JsonValue::String(LosslessString::from("tool-prefix-changed"))
    );
    let unpriced = own
        .models
        .as_ref()
        .unwrap()
        .iter()
        .find(|spend| spend.model.id.as_str() == Some("unpriced"))
        .unwrap();
    assert_eq!(
        unpriced.cost, None,
        "an unpriced model reports no cost instead of a fabricated zero"
    );
    let catalog = own
        .models
        .as_ref()
        .unwrap()
        .iter()
        .find(|spend| spend.model.id.as_str() == Some("catalog"))
        .unwrap()
        .encode();
    assert_eq!(
        at(&catalog, "costProvenance"),
        &JsonValue::String(LosslessString::from("current_catalog"))
    );
}

#[test]
fn explicit_subtree_and_family_scopes_keep_prepared_recursive_totals() {
    let fixture = Fixture::new(&[
        ("ses_root", None),
        ("ses_child", Some("ses_root")),
        ("ses_grandchild", Some("ses_child")),
    ]);
    fixture.write(vec![
        Spec::new("ses_root", "prq_root", 1, 10).row(),
        Spec::new("ses_child", "prq_child", 1, 20).row(),
        Spec::new("ses_grandchild", "prq_grandchild", 1, 30).row(),
    ]);
    fixture.publish();
    let baseline = fixture.queued();
    for name in ["ses_root", "ses_child", "ses_grandchild"] {
        assert_eq!(fixture.own(name).logical.get(), 1, "{name}");
    }
    assert_eq!(fixture.queued(), baseline);

    let recursive = |name: &str| {
        let id = id(name);
        let first = prepared_or_request(
            &fixture.service,
            Some(&id),
            Some(Selection::Subtree),
            None,
            || fixture.service.usage(&id, Some(Selection::Subtree)),
        )
        .unwrap();
        assert!(
            first.is_err(),
            "{name} recursive totals are prepared on request"
        );
        fixture
            .store
            .client()
            .analytics()
            .unwrap()
            .prepare_presentations()
            .unwrap();
        fixture
            .service
            .usage(&id, Some(Selection::Subtree))
            .unwrap()
    };
    let family = recursive("ses_root");
    assert_eq!(
        (
            family.scope.as_ref().map(|scope| scope.0.clone()),
            family.logical.get()
        ),
        (Some("family".into()), 3)
    );
    let subtree = recursive("ses_child");
    assert_eq!(
        (
            subtree.scope.as_ref().map(|scope| scope.0.clone()),
            subtree.logical.get()
        ),
        (Some("subtree".into()), 2)
    );
    let leaf = fixture
        .service
        .usage(&id("ses_grandchild"), Some(Selection::Subtree))
        .unwrap();
    assert_eq!(
        without_scope(&leaf),
        without_scope(&fixture.own("ses_grandchild")),
        "a childless subtree read resolves to the incremental own summary"
    );
    assert_eq!(fixture.own("ses_root").logical.get(), 1);
}
