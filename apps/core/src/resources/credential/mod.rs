use crate::exec::TaskHandle;
use see::sync as watch;
use std::{
    collections::BTreeMap,
    fmt,
    future::Future,
    ops::Bound,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use ycoding_schema::{LosslessString, credential};
use ycoding_store::{
    Client, IndexOrder, IndexQuery, KeyPart, TableSpec, Write,
    resources::{Credential, CredentialTable, Secret},
    tuple_key,
};

mod session;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    Storage,
    UnknownOutcome,
    ProfileUnavailable,
    InvalidCredential,
    ClaudeCliUnavailable,
    ClaudeCliMissing,
    ClaudeCliProfileUnavailable,
    ClaudeCliUnauthenticated,
    ClaudeCliNonSubscription,
    ClaudeCliIncompatible,
    ClaudeAgent(&'static str),
    ClaudeCliLoginUnavailable,
    ClaudeCliLoginTimedOut,
    GrokDeviceLink,
    GrokDeviceResponse,
    GrokDeviceTransport,
    GrokDeviceHttp(u16),
    Rejected,
    Denied,
    Expired,
    ProviderRetired,
    CodeRequired,
    Closed,
}
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Storage => "Credential storage failed",
            Self::UnknownOutcome => "Authentication outcome is unknown; reconcile before retrying",
            Self::ProfileUnavailable => "Selected profile is unavailable; select the profile again",
            Self::InvalidCredential => "Invalid credential",
            Self::ClaudeCliUnavailable => crate::resources::auth::claude::CLI_REQUIRED,
            Self::ClaudeCliMissing => "Claude Code executable is missing or could not start",
            Self::ClaudeCliProfileUnavailable => "The selected Claude Code profile directory is unavailable; reconnect that profile",
            Self::ClaudeCliUnauthenticated => "The selected Claude Code profile is not signed in",
            Self::ClaudeCliNonSubscription => "The selected Claude Code profile does not use a Claude subscription; reconnect with a Claude subscription",
            Self::ClaudeCliIncompatible => "Claude Code did not report the capabilities required for the selected profile and model",
            Self::ClaudeAgent(message) => message,
            Self::ClaudeCliLoginUnavailable => "Claude Code did not provide a supported browser sign-in link",
            Self::ClaudeCliLoginTimedOut => "Claude Code sign-in timed out",
            Self::GrokDeviceLink => "Grok sign-in stopped because the verification link was missing or untrusted.",
            Self::GrokDeviceResponse => "Grok sign-in received an incomplete or invalid device response.",
            Self::GrokDeviceTransport => "Grok sign-in could not read a response from the xAI device endpoint.",
            Self::GrokDeviceHttp(status) => return write!(f, "Grok sign-in failed at the xAI device endpoint (HTTP {status})."),
            Self::Rejected => "Authorization failed",
            Self::Denied => "Authorization was denied",
            Self::Expired => "Authorization expired before it was approved; start sign-in again",
            Self::ProviderRetired => ycoding_schema::provider::RETIRED_DIAGNOSTIC,
            Self::CodeRequired => "Authorization code is required",
            Self::Closed => "Credential service is closed",
        })
    }
}
impl std::error::Error for Error {}
impl From<ycoding_store::Error> for Error {
    fn from(error: ycoding_store::Error) -> Self {
        match error {
            ycoding_store::Error::CommitUncertain(_) => Self::UnknownOutcome,
            _ => Self::Storage,
        }
    }
}

#[derive(Clone, PartialEq)]
pub struct Info(Credential);
impl Info {
    pub fn id(&self) -> &LosslessString {
        &self.0.id
    }
    pub fn integration_id(&self) -> &LosslessString {
        self.0
            .integration_id
            .as_ref()
            .expect("validated integration")
    }
    pub fn label(&self) -> &LosslessString {
        &self.0.label
    }
    pub fn secret(&self) -> &Secret {
        &self.0.value
    }
    pub fn generation(&self) -> i64 {
        self.0.generation
    }
    pub fn account_generation(&self) -> i64 {
        self.0.account_generation
    }
    pub fn active(&self) -> bool {
        self.0.active == Some(1)
    }
    pub fn needs_refresh(&self, now: i64) -> Result<bool, Error> {
        Ok(
            matches!(self.0.value.domain().map_err(|_| Error::InvalidCredential)?, credential::Value::OAuth(value) if value.expires.get() <= now.saturating_add(300_000)),
        )
    }
}
impl fmt::Debug for Info {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Credential([redacted])")
    }
}
impl fmt::Display for Info {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(self, f)
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct Binding {
    provider: LosslessString,
    integration: LosslessString,
    profile: LosslessString,
    credential: LosslessString,
    account_generation: i64,
}
impl fmt::Debug for Binding {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ProfileBinding([redacted])")
    }
}
impl fmt::Display for Binding {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(self, f)
    }
}

type RefreshKey = (LosslessString, i64, i64);
type RefreshResult = Result<Option<Info>, Error>;
#[derive(PartialEq, Eq, Ord, PartialOrd)]
struct McpProfile {
    integration: LosslessString,
    account: Option<(LosslessString, i64, i64)>,
}
impl McpProfile {
    fn new(integration: &LosslessString, account: Option<&Info>) -> Self {
        Self {
            integration: integration.clone(),
            account: account.map(|info| {
                (
                    info.id().clone(),
                    info.account_generation(),
                    info.0.time_created,
                )
            }),
        }
    }
}

pub(super) struct McpChallenge {
    pub issuer: String,
    pub resource_metadata: Option<url::Url>,
    pub scope: Option<String>,
}

const MCP_LOGIN_WINDOW: Duration = Duration::from_secs(600);
struct Refreshes {
    closed: bool,
    pending: BTreeMap<RefreshKey, watch::Receiver<Option<RefreshResult>>>,
    tasks: Vec<TaskHandle<()>>,
}
struct Inner {
    store: Client,
    refreshes: Mutex<Refreshes>,
    failures: Mutex<BTreeMap<LosslessString, String>>,
    mcp_challenges: Mutex<BTreeMap<McpProfile, (Instant, McpChallenge)>>,
}
#[derive(Clone)]
pub struct Service(Arc<Inner>);
impl Service {
    pub(crate) fn versions(&self) -> Result<ycoding_store::Versions, Error> {
        if self.0.refreshes.lock().map_err(|_| Error::Closed)?.closed {
            return Err(Error::Closed);
        }
        self.0
            .store
            .snapshot()?
            .versions(&[CredentialTable::NAME])
            .ok_or(Error::Storage)
    }

    pub(crate) fn versions_current(&self, versions: &ycoding_store::Versions) -> bool {
        self.0.refreshes.lock().is_ok_and(|state| !state.closed)
            && self.0.store.versions_current(versions)
    }

    pub fn new(store: Client) -> Self {
        Self(Arc::new(Inner {
            store,
            refreshes: Mutex::new(Refreshes {
                closed: false,
                pending: BTreeMap::new(),
                tasks: Vec::new(),
            }),
            failures: Mutex::new(BTreeMap::new()),
            mcp_challenges: Mutex::default(),
        }))
    }

    pub(super) fn remember_mcp_challenge(
        &self,
        integration: &LosslessString,
        account: Option<&Info>,
        challenge: McpChallenge,
    ) -> Result<(), Error> {
        let key = McpProfile::new(integration, account);
        let mut pending = self.0.mcp_challenges.lock().map_err(|_| Error::Closed)?;
        pending.retain(|_, (created, _)| created.elapsed() < MCP_LOGIN_WINDOW);
        if pending.len() >= 128 && !pending.contains_key(&key) {
            return Err(Error::Rejected);
        }
        pending.insert(key, (Instant::now(), challenge));
        Ok(())
    }

    pub(super) fn take_mcp_challenge(
        &self,
        integration: &LosslessString,
        account: Option<&Info>,
    ) -> Result<Option<McpChallenge>, Error> {
        let mut pending = self.0.mcp_challenges.lock().map_err(|_| Error::Closed)?;
        Ok(pending
            .remove(&McpProfile::new(integration, account))
            .filter(|(created, _)| created.elapsed() < MCP_LOGIN_WINDOW)
            .map(|(_, challenge)| challenge))
    }

    pub fn refresh_failure(&self, id: &LosslessString) -> Option<String> {
        self.0
            .failures
            .lock()
            .ok()
            .and_then(|failures| failures.get(id).cloned())
    }
    fn record_failure(&self, id: &LosslessString, failure: Option<String>) {
        if let Ok(mut failures) = self.0.failures.lock() {
            match failure {
                Some(message) => failures.insert(id.clone(), message),
                None => failures.remove(id),
            };
        }
    }

    pub fn all(&self) -> Result<Vec<Info>, Error> {
        let snapshot = self.0.store.snapshot()?;
        let mut rows = Vec::new();
        let mut cursor = None;
        loop {
            let page = snapshot.scan::<CredentialTable>(
                cursor.as_deref().map_or(Bound::Unbounded, Bound::Excluded),
                Bound::Unbounded,
                128,
            )?;
            let last = page.last().map(CredentialTable::primary_key);
            rows.extend(
                page.into_iter()
                    .filter(|row| row.integration_id.as_ref().is_some_and(|id| !id.is_empty()))
                    .map(Info),
            );
            if last.is_none() {
                break;
            }
            cursor = last;
        }
        rows.sort_by_key(|row| row.0.time_created);
        Ok(rows)
    }
    pub fn list(&self, integration: &LosslessString) -> Result<Vec<Info>, Error> {
        self.for_integrations([integration])
    }
    pub fn for_integrations<'a>(
        &self,
        integrations: impl IntoIterator<Item = &'a LosslessString>,
    ) -> Result<Vec<Info>, Error> {
        let snapshot = self.0.store.snapshot()?;
        let mut rows = Vec::new();
        for integration in integrations {
            let prefix = identity(integration);
            let mut after = None;
            loop {
                let page = snapshot.index_range::<CredentialTable>(
                    "credential_integration_created_idx",
                    IndexQuery {
                        lower: Bound::Unbounded,
                        upper: Bound::Unbounded,
                        prefix: Some(&prefix),
                        order: IndexOrder::Ascending,
                        after: after.as_ref(),
                        limit: 128,
                    },
                )?;
                let done = page.len() < 128;
                after = page.last().map(|entry| entry.cursor.clone());
                rows.extend(page.into_iter().map(|entry| Info(entry.record)));
                if done {
                    break;
                }
            }
        }
        Ok(rows)
    }
    pub fn get(&self, id: &LosslessString) -> Result<Option<Info>, Error> {
        Ok(self
            .0
            .store
            .snapshot()?
            .get::<CredentialTable>(&identity(id))?
            .filter(|row| row.integration_id.as_ref().is_some_and(|id| !id.is_empty()))
            .map(Info))
    }
    pub fn active(&self, integration: &LosslessString) -> Result<Option<Info>, Error> {
        let rows = self.list(integration)?;
        Ok(rows
            .iter()
            .rev()
            .find(|row| row.active())
            .cloned()
            .or_else(|| rows.last().cloned()))
    }
    pub fn current_account(&self, expected: &Info) -> Result<Info, Error> {
        let current = self.get(expected.id())?.ok_or(Error::ProfileUnavailable)?;
        if current.integration_id() != expected.integration_id()
            || current.account_generation() != expected.account_generation()
        {
            return Err(Error::ProfileUnavailable);
        }
        Ok(current)
    }
    pub fn bind(
        &self,
        provider: LosslessString,
        integration: LosslessString,
        profile: LosslessString,
    ) -> Result<Binding, Error> {
        let matching: Vec<_> = self
            .list(&integration)?
            .into_iter()
            .filter(|row| row.label() == &profile)
            .collect();
        if matching.len() != 1 {
            return Err(Error::ProfileUnavailable);
        }
        Ok(Binding {
            provider,
            integration,
            profile,
            credential: matching[0].id().clone(),
            account_generation: matching[0].account_generation(),
        })
    }
    pub fn resolve_binding(&self, binding: &Binding) -> Result<Info, Error> {
        let matching: Vec<_> = self
            .list(&binding.integration)?
            .into_iter()
            .filter(|row| row.label() == &binding.profile)
            .collect();
        if matching.len() != 1
            || matching[0].id() != &binding.credential
            || matching[0].account_generation() != binding.account_generation
        {
            return Err(Error::ProfileUnavailable);
        }
        Ok(matching.into_iter().next().expect("one matching profile"))
    }
    pub fn resolve_selection(
        &self,
        provider: &LosslessString,
        integration: &LosslessString,
        profile: &LosslessString,
        binding: &Binding,
    ) -> Result<Info, Error> {
        if provider != &binding.provider
            || integration != &binding.integration
            || profile != &binding.profile
        {
            return Err(Error::ProfileUnavailable);
        }
        self.resolve_binding(binding)
    }
    pub async fn create(
        &self,
        id: LosslessString,
        integration: LosslessString,
        label: Option<LosslessString>,
        value: Secret,
        now: i64,
    ) -> Result<Info, Error> {
        let info = self
            .0
            .store
            .submit(move |tx| {
                let label = label.unwrap_or_else(|| "default".into());
                let rows = transaction_rows(tx)?;
                let existing = rows
                    .iter()
                    .find(|row| {
                        row.integration_id.as_ref() == Some(&integration) && row.label == label
                    })
                    .cloned();
                for mut row in rows
                    .into_iter()
                    .filter(|row| row.integration_id.as_ref() == Some(&integration))
                {
                    row.active = Some(0);
                    row.time_updated = now;
                    CredentialTable::put(tx, &row)?;
                }
                let row = match existing {
                    Some(mut row) => {
                        if row.value != value {
                            row.generation = increment(tx, row.generation)?;
                        }
                        row.account_generation = increment(tx, row.account_generation)?;
                        row.value = value;
                        row.active = Some(1);
                        row.time_updated = now;
                        CredentialTable::put(tx, &row)?;
                        row
                    }
                    None => {
                        let row = Credential {
                            id,
                            integration_id: Some(integration),
                            label,
                            value,
                            connector_id: None,
                            method_id: None,
                            active: Some(1),
                            generation: 0,
                            account_generation: 0,
                            time_created: now,
                            time_updated: now,
                        };
                        CredentialTable::insert(tx, &row)?;
                        row
                    }
                };
                Ok(Info(row))
            })?
            .await?;
        self.record_failure(info.id(), None);
        Ok(info)
    }
    pub async fn update(
        &self,
        id: LosslessString,
        label: Option<LosslessString>,
        value: Option<Secret>,
        now: i64,
    ) -> Result<(), Error> {
        if label.is_none() && value.is_none() {
            return Ok(());
        }
        let replaced = value.is_some().then(|| id.clone());
        self.0
            .store
            .submit(move |tx| {
                let Some(mut row) = tx.get::<CredentialTable>(&identity(&id))? else {
                    return Ok(());
                };
                if let Some(label) = label {
                    row.label = label;
                }
                if let Some(value) = value {
                    if row.value != value {
                        row.generation = increment(tx, row.generation)?;
                        row.account_generation = increment(tx, row.account_generation)?;
                    }
                    row.value = value;
                }
                row.time_updated = now;
                CredentialTable::put(tx, &row)
            })?
            .await?;
        if let Some(id) = replaced {
            self.record_failure(&id, None);
        }
        Ok(())
    }
    pub async fn update_if_matching(
        &self,
        id: LosslessString,
        expected_generation: i64,
        expected_account_generation: i64,
        value: Secret,
        now: i64,
    ) -> Result<Option<Info>, Error> {
        self.update_matching(
            id,
            expected_generation,
            expected_account_generation,
            None,
            value,
            now,
        )
        .await
    }
    pub(crate) async fn rotate_mcp_if_matching(
        &self,
        expected: &Info,
        value: Secret,
        now: i64,
    ) -> Result<Option<Info>, Error> {
        if !expected
            .integration_id()
            .as_str()
            .is_some_and(|id| id.starts_with("mcp_"))
            || !matches!((expected.secret().domain(), value.domain()),
                (Ok(credential::Value::OAuth(old)), Ok(credential::Value::OAuth(new))) if old.method_id == new.method_id)
        {
            return Err(Error::InvalidCredential);
        }
        self.update_matching(
            expected.id().clone(),
            expected.generation(),
            expected.account_generation(),
            Some(expected.integration_id().clone()),
            value,
            now,
        )
        .await
    }
    async fn update_matching(
        &self,
        id: LosslessString,
        expected_generation: i64,
        expected_account_generation: i64,
        rotating_integration: Option<LosslessString>,
        value: Secret,
        now: i64,
    ) -> Result<Option<Info>, Error> {
        let replaced = id.clone();
        let updated = self
            .0
            .store
            .submit(move |tx| {
                let Some(mut row) = tx.get::<CredentialTable>(&identity(&id))? else {
                    return Ok(None);
                };
                if row.generation != expected_generation
                    || row.account_generation != expected_account_generation
                    || rotating_integration
                        .as_ref()
                        .is_some_and(|integration| row.integration_id.as_ref() != Some(integration))
                {
                    return Ok(None);
                }
                if row.value != value {
                    row.generation = increment(tx, row.generation)?;
                    if rotating_integration.is_none() {
                        row.account_generation = increment(tx, row.account_generation)?;
                    }
                }
                row.value = value;
                row.time_updated = now;
                CredentialTable::put(tx, &row)?;
                Ok(Some(Info(row)))
            })?
            .await?;
        if updated.is_some() {
            self.record_failure(&replaced, None);
        }
        Ok(updated)
    }
    pub async fn activate(&self, id: LosslessString, now: i64) -> Result<(), Error> {
        Ok(self
            .0
            .store
            .submit(move |tx| {
                let Some(selected) = tx.get::<CredentialTable>(&identity(&id))? else {
                    return Ok(());
                };
                let Some(integration) = selected.integration_id else {
                    return Ok(());
                };
                if integration.is_empty() {
                    return Ok(());
                }
                for mut row in transaction_rows(tx)?
                    .into_iter()
                    .filter(|row| row.integration_id.as_ref() == Some(&integration))
                {
                    row.active = Some(i64::from(row.id == id));
                    row.time_updated = now;
                    CredentialTable::put(tx, &row)?;
                }
                Ok(())
            })?
            .await?)
    }
    pub async fn remove(&self, id: LosslessString, now: i64) -> Result<(), Error> {
        let removed = id.clone();
        self.0
            .store
            .submit(move |tx| {
                let Some(selected) = tx.get::<CredentialTable>(&identity(&id))? else {
                    return Ok(());
                };
                tx.delete::<CredentialTable>(&identity(&id))?;
                if selected.integration_id.is_none() || selected.active != Some(1) {
                    return Ok(());
                }
                if let Some(mut remaining) = transaction_rows(tx)?
                    .into_iter()
                    .filter(|row| row.integration_id == selected.integration_id)
                    .max_by_key(|row| row.time_created)
                {
                    remaining.active = Some(1);
                    remaining.time_updated = now;
                    CredentialTable::put(tx, &remaining)?;
                }
                Ok(())
            })?
            .await?;
        self.record_failure(&removed, None);
        Ok(())
    }

    pub async fn remove_if_matching(
        &self,
        id: LosslessString,
        expected_generation: i64,
        expected_account_generation: i64,
        now: i64,
    ) -> Result<bool, Error> {
        self.remove_matching(
            id,
            expected_generation,
            expected_account_generation,
            None,
            now,
        )
        .await
    }
    pub(crate) async fn remove_mcp_if_matching(
        &self,
        expected: &Info,
        now: i64,
    ) -> Result<bool, Error> {
        if !expected
            .integration_id()
            .as_str()
            .is_some_and(|id| id.starts_with("mcp_"))
        {
            return Err(Error::InvalidCredential);
        }
        self.remove_matching(
            expected.id().clone(),
            expected.generation(),
            expected.account_generation(),
            Some(expected.integration_id().clone()),
            now,
        )
        .await
    }
    async fn remove_matching(
        &self,
        id: LosslessString,
        expected_generation: i64,
        expected_account_generation: i64,
        expected_integration: Option<LosslessString>,
        now: i64,
    ) -> Result<bool, Error> {
        let removed = id.clone();
        let deleted = self
            .0
            .store
            .submit(move |tx| {
                let Some(selected) = tx.get::<CredentialTable>(&identity(&id))? else {
                    return Ok(false);
                };
                if selected.generation != expected_generation
                    || selected.account_generation != expected_account_generation
                    || expected_integration.as_ref().is_some_and(|integration| {
                        selected.integration_id.as_ref() != Some(integration)
                    })
                {
                    return Ok(false);
                }
                tx.delete::<CredentialTable>(&identity(&id))?;
                if selected.integration_id.is_none() || selected.active != Some(1) {
                    return Ok(true);
                }
                if let Some(mut remaining) = transaction_rows(tx)?
                    .into_iter()
                    .filter(|row| row.integration_id == selected.integration_id)
                    .max_by_key(|row| row.time_created)
                {
                    remaining.active = Some(1);
                    remaining.time_updated = now;
                    CredentialTable::put(tx, &remaining)?;
                }
                Ok(true)
            })?
            .await?;
        if deleted {
            self.record_failure(&removed, None);
        }
        Ok(deleted)
    }

    pub async fn refresh(
        &self,
        expected: Info,
        now: i64,
        refresh: impl Future<Output = Result<Secret, Error>> + Send + 'static,
    ) -> RefreshResult {
        let finished: Vec<_> = {
            let mut state = self.0.refreshes.lock().map_err(|_| Error::Closed)?;
            state
                .tasks
                .extract_if(.., |task| task.is_finished())
                .collect()
        };
        for task in finished {
            task.await.map_err(|_| Error::UnknownOutcome)?;
        }
        let key = (
            expected.id().clone(),
            expected.generation(),
            expected.account_generation(),
        );
        let mut receiver = {
            let mut state = self.0.refreshes.lock().map_err(|_| Error::Closed)?;
            if state.closed {
                return Err(Error::Closed);
            }
            if let Some(pending) = state.pending.get(&key) {
                pending.clone()
            } else {
                let (sender, receiver) = watch::channel(None);
                state.pending.insert(key.clone(), receiver.clone());
                let service = self.clone();
                state.tasks.push(crate::exec::spawn(async move {
                    let id = expected.id().clone();
                    let result = service.perform_refresh(expected, now, refresh).await;
                    match &result {
                        Ok(Some(_)) => service.record_failure(&id, None),
                        Err(error) => service.record_failure(&id, Some(error.to_string())),
                        Ok(None) => (),
                    }
                    let _ = sender.send_replace(Some(result.clone()));
                    if result != Err(Error::UnknownOutcome)
                        && let Ok(mut state) = service.0.refreshes.lock()
                    {
                        state.pending.remove(&key);
                    }
                }));
                receiver
            }
        };
        loop {
            if let Some(result) = receiver.borrow_and_update().clone() {
                return result;
            }
            if receiver.changed().await.is_err() {
                return receiver
                    .borrow_and_update()
                    .clone()
                    .unwrap_or(Err(Error::UnknownOutcome));
            }
        }
    }
    async fn perform_refresh(
        &self,
        expected: Info,
        now: i64,
        refresh: impl Future<Output = Result<Secret, Error>>,
    ) -> RefreshResult {
        let before = self.get(expected.id())?;
        if !before.as_ref().is_some_and(|row| {
            row.generation() == expected.generation()
                && row.account_generation() == expected.account_generation()
        }) {
            return self.rotated(&expected, now);
        }
        let value = match refresh.await {
            Ok(value) => value,
            Err(error) => {
                return self
                    .rotated(&expected, now)?
                    .map_or(Err(error), |row| Ok(Some(row)));
            }
        };
        if !matches!(
            value.domain().map_err(|_| Error::InvalidCredential)?,
            credential::Value::OAuth(_)
        ) {
            return Err(Error::InvalidCredential);
        }
        let compare = expected.clone();
        let updated = self
            .0
            .store
            .submit(move |tx| {
                let Some(mut row) = tx.get::<CredentialTable>(&identity(compare.id()))? else {
                    return Ok(None);
                };
                if row.generation != compare.generation()
                    || row.account_generation != compare.account_generation()
                {
                    return Ok(None);
                }
                row.value = value;
                row.generation = increment(tx, row.generation)?;
                row.time_updated = now;
                CredentialTable::put(tx, &row)?;
                Ok(Some(Info(row)))
            })?
            .await?;
        if updated.is_some() {
            return Ok(updated);
        }
        self.rotated(&expected, now)
    }
    fn rotated(&self, expected: &Info, now: i64) -> RefreshResult {
        let Some(row) = self.get(expected.id())? else {
            return Ok(None);
        };
        if row.integration_id() != expected.integration_id()
            || row.account_generation() != expected.account_generation()
            || row.generation() <= expected.generation()
        {
            return Ok(None);
        }
        let current = row
            .secret()
            .domain()
            .map_err(|_| Error::InvalidCredential)?;
        let old = expected
            .secret()
            .domain()
            .map_err(|_| Error::InvalidCredential)?;
        if matches!((current, old), (credential::Value::OAuth(current), credential::Value::OAuth(old)) if current.method_id == old.method_id && current.expires.get() > now.saturating_add(300_000))
        {
            return Ok(Some(row));
        }
        Ok(None)
    }
    pub async fn shutdown(&self) -> Result<(), Error> {
        let mut tasks = {
            let mut state = self.0.refreshes.lock().map_err(|_| Error::Closed)?;
            state.closed = true;
            std::mem::take(&mut state.tasks)
        };
        for task in &mut tasks {
            if !task.is_finished() {
                task.abort();
            }
        }
        let mut failed = false;
        for task in tasks {
            failed |= task.await.is_err_and(|error| !error.is_cancelled());
        }
        if failed {
            return Err(Error::UnknownOutcome);
        }
        Ok(())
    }
}

fn identity(id: &LosslessString) -> Vec<u8> {
    tuple_key(&[KeyPart::String(id)])
}
fn increment(tx: &mut Write<'_>, value: i64) -> Result<i64, ycoding_store::Error> {
    value.checked_add(1).ok_or_else(|| {
        tx.reject(ycoding_store::Error::Rejected(
            "credential generation exhausted",
        ))
    })
}
fn transaction_rows(tx: &mut Write<'_>) -> Result<Vec<Credential>, ycoding_store::Error> {
    let mut rows = Vec::new();
    let mut cursor = None;
    loop {
        let page = tx.scan::<CredentialTable>(
            cursor.as_deref().map_or(Bound::Unbounded, Bound::Excluded),
            Bound::Unbounded,
            128,
        )?;
        let last = page.last().map(CredentialTable::primary_key);
        rows.extend(page);
        if last.is_none() {
            break;
        }
        cursor = last;
    }
    Ok(rows)
}
