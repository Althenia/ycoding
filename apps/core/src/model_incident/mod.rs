pub mod guidance;
pub mod record;
mod report;

use crate::session::store::projection::Projection;
use std::{ops::Bound, sync::Arc};
use ycoding_schema::{
    DomainDecode, JsonValue, LosslessString, agent, guardrail, model, model_incident, provider,
    schema::NonNegativeInt, session,
};
use ycoding_store::{
    Client, IndexOrder, IndexQuery, KeyPart,
    model_incident::{
        GuidanceClear, GuidanceClearTable, Incident, IncidentTable, MODEL_AGENT_INDEX, MODEL_INDEX,
    },
    tuple_key,
};

pub const SLICE_ROWS: usize = 10_000;
pub const REPORT_LIMIT: i64 = 200;
pub const RECENT_LIMIT: i64 = 50;
const RECENT_DEFAULT: i64 = 20;

#[derive(Debug)]
pub enum Error {
    InvalidInput(&'static str),
    Store(ycoding_store::Error),
    Worker(crate::exec::TaskError),
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidInput(message) => f.write_str(message),
            Self::Store(error) => write!(f, "model incidents: {error}"),
            Self::Worker(error) => write!(f, "model incidents: {error}"),
        }
    }
}
impl std::error::Error for Error {}
impl From<ycoding_store::Error> for Error {
    fn from(error: ycoding_store::Error) -> Self {
        Self::Store(error)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ModelKey {
    pub provider: provider::Id,
    pub model: model::Id,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ReportInput {
    pub group: model_incident::Group,
    pub from: Option<i64>,
    pub to: Option<i64>,
    pub offset: Option<i64>,
    pub limit: Option<i64>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct RecentInput {
    pub provider: provider::Id,
    pub model: model::Id,
    pub agent: Option<agent::Id>,
    pub limit: Option<i64>,
}

pub(crate) fn recover_durable_if_needed(
    client: &Client,
) -> Result<crate::session::index::Recovery, ycoding_store::Error> {
    report::Index::recover_durable_if_needed(client)
}

#[derive(Clone)]
pub struct Service {
    client: Client,
    reports: Arc<Projection<report::Index>>,
}

impl Service {
    pub fn new(client: Client) -> Self {
        Self {
            reports: report::Index::attach(&client),
            client,
        }
    }

    pub async fn report(&self, input: ReportInput) -> Result<model_incident::Report, Error> {
        let offset = input.offset.unwrap_or(0);
        let limit = input.limit.unwrap_or(REPORT_LIMIT);
        let from = input.from.unwrap_or(0);
        if offset < 0 {
            return Err(Error::InvalidInput(
                "Incident report offset must be a nonnegative integer",
            ));
        }
        if !(1..=REPORT_LIMIT).contains(&limit) {
            return Err(Error::InvalidInput(
                "Incident report limit must be 1 to 200",
            ));
        }
        if from < 0 || input.to.is_some_and(|to| to < from) {
            return Err(Error::InvalidInput(
                "Incident report range must be ordered millisecond times",
            ));
        }
        let by_agent = input.group.0.as_str() == Some("agent");
        let offset = usize::try_from(offset).unwrap_or(usize::MAX);
        let limit = limit as usize;
        let window = report::Window {
            from,
            to: input.to,
            by_agent,
        };
        let deadline = std::time::Instant::now() + report::RANK_TIMEOUT;
        let (total, rows) = loop {
            let index = self.reports.ready_by(deadline).await?;
            match index
                .page_until(&self.client, window, offset, limit, deadline)
                .await
            {
                Ok(page) => break page,
                Err(Error::Store(error))
                    if std::time::Instant::now() < deadline
                        && crate::session::index::is_recovering(&error) =>
                {
                    crate::exec::sleep(crate::session::index::RECOVERY_POLL).await;
                }
                Err(error) => return Err(error),
            }
        };
        let groups = number(total as i64)?;
        let rows = rows
            .into_iter()
            .map(|((provider_id, model_id, agent), counts)| {
                Ok(model_incident::ReportRow {
                    provider_id: provider::Id(provider_id),
                    model_id,
                    agent,
                    fallbacks: number(counts.fallbacks)?,
                    escalated: number(counts.escalated)?,
                    rejected: number(counts.rejected)?,
                    last: number(counts.last)?,
                })
            })
            .collect::<Result<_, Error>>()?;
        Ok(model_incident::Report { rows, groups })
    }

    pub async fn recent<Waiting>(
        &self,
        input: RecentInput,
        waiting: impl Fn(model_incident::Retry) -> Waiting,
    ) -> Result<model_incident::Recent, Error>
    where
        Waiting: Future<Output = bool>,
    {
        let limit = input.limit.unwrap_or(RECENT_DEFAULT);
        if !(1..=RECENT_LIMIT).contains(&limit) {
            return Err(Error::InvalidInput("Recent incident limit must be 1 to 50"));
        }
        let client = self.client.clone();
        let rows = self
            .blocking(move || {
                let mut prefix = vec![
                    KeyPart::String(&input.provider.0),
                    KeyPart::String(&input.model),
                ];
                if let Some(agent) = &input.agent {
                    prefix.push(KeyPart::String(agent));
                }
                let prefix = tuple_key(&prefix);
                crate::skip::index_page::<IncidentTable>(
                    &client.snapshot()?,
                    if input.agent.is_some() {
                        MODEL_AGENT_INDEX
                    } else {
                        MODEL_INDEX
                    },
                    IndexQuery {
                        lower: Bound::Unbounded,
                        upper: Bound::Unbounded,
                        prefix: Some(&prefix),
                        order: IndexOrder::Descending,
                        after: None,
                        limit: limit as usize,
                    },
                    "model incidents",
                )
            })
            .await?;
        let mut items = Vec::new();
        for row in rows.records {
            let target = retry_target(&row);
            let Ok(mut item) = item(row) else {
                crate::skip::report("model incidents", "", crate::skip::UNUSABLE);
                continue;
            };
            if let Some(target) = target
                && waiting(target.clone()).await
            {
                item.retry = Some(target);
            }
            items.push(item);
        }
        Ok(model_incident::Recent { items })
    }

    pub async fn guidance(
        &self,
        model: ModelKey,
        enabled: bool,
        now: i64,
    ) -> Result<model_incident::Guidance, Error> {
        let client = self.client.clone();
        let (text, cleared) = self
            .blocking(move || {
                let snapshot = client.snapshot()?;
                Ok((
                    guidance::text(&snapshot, &model, now)?,
                    crate::skip::get::<GuidanceClearTable>(
                        &snapshot,
                        &watermark_key(&model),
                        "model guidance",
                    )?,
                ))
            })
            .await?;
        Ok(model_incident::Guidance {
            text: text.map(LosslessString::from),
            cleared_at: cleared.map(|row| number(row.cleared_at)).transpose()?,
            enabled,
        })
    }

    pub async fn clear(&self, model: ModelKey, now: i64) -> Result<i64, Error> {
        Ok(self
            .client
            .submit(move |tx| {
                let key = watermark_key(&model);
                let cleared_at = tx
                    .get::<GuidanceClearTable>(&key)?
                    .map_or(now, |row| row.cleared_at.max(now));
                GuidanceClearTable::put(
                    tx,
                    &GuidanceClear {
                        provider_id: model.provider.0.clone(),
                        model_id: model.model.clone(),
                        cleared_at,
                    },
                )?;
                Ok(cleared_at)
            })?
            .await?)
    }

    async fn blocking<T: Send + 'static>(
        &self,
        work: impl FnOnce() -> Result<T, ycoding_store::Error> + Send + 'static,
    ) -> Result<T, Error> {
        Ok(crate::exec::spawn_blocking(work)
            .await
            .map_err(Error::Worker)??)
    }
}

fn item(row: Incident) -> Result<model_incident::Item, Error> {
    Ok(model_incident::Item {
        id: model_incident::Id(row.id),
        time: number(row.time_created)?,
        kind: model_incident::Kind(row.kind),
        category: row.category,
        rule_ids: row.rule_ids.domain()?,
        agent: row.agent,
        variant: row.variant,
        profile: row.profile.map(model::ProfileName),
        target: row.target.map(|target| target.domain()).transpose()?,
        decided_by: row
            .decided_by
            .map(|stored| match stored.as_str() {
                Some("human") => "client".into(),
                _ => stored,
            })
            .map(model_incident::DecidedBy),
        retry: None,
    })
}

fn retry_target(row: &Incident) -> Option<model_incident::Retry> {
    if row.kind.as_str() != Some(record::ESCALATED) {
        return None;
    }
    Some(model_incident::Retry {
        session_id: session::Id::decode(&JsonValue::String(row.session_id.clone())).ok()?,
        request_id: guardrail::RequestId::decode(&JsonValue::String(row.request_id.clone()?))
            .ok()?,
    })
}

fn watermark_key(model: &ModelKey) -> Vec<u8> {
    tuple_key(&[
        KeyPart::String(&model.provider.0),
        KeyPart::String(&model.model),
    ])
}

fn number(value: i64) -> Result<NonNegativeInt, Error> {
    NonNegativeInt::new(value).map_err(|_| {
        Error::Store(ycoding_store::Error::Incompatible(
            "model incident count is out of range",
        ))
    })
}
