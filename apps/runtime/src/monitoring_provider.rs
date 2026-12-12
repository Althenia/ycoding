use std::sync::{Arc, RwLock, RwLockReadGuard};
use ycoding_core::ycoding_store::{
    AnalyticsPrivacyFence, Client,
    analytics::{
        Error, Handle,
        reports::{self, ProviderReport, TaskReport, TerminalRender},
    },
};

const WINDOW_MS: u64 = 86_400_000;

struct Publication {
    client: Client,
    fence: AnalyticsPrivacyFence,
    provider: Option<Arc<ProviderReport>>,
    terminal: Option<TerminalRender>,
    tasks: Option<Arc<TaskReport>>,
}

static PUBLICATION: RwLock<Option<Publication>> = RwLock::new(None);

fn publication() -> Option<RwLockReadGuard<'static, Option<Publication>>> {
    let guard = PUBLICATION.try_read().ok()?;
    let publication = guard.as_ref()?;
    publication
        .client
        .analytics_privacy_current(&publication.fence)
        .then_some(guard)
}

pub(crate) fn latest() -> Option<Arc<ProviderReport>> {
    publication()?.as_ref()?.provider.clone()
}

pub(crate) fn terminal_render() -> Option<TerminalRender> {
    publication()?.as_ref()?.terminal
}

pub(crate) fn tasks() -> Option<Arc<TaskReport>> {
    publication()?.as_ref()?.tasks.clone()
}

pub(crate) fn refresh(client: &Client, analytics: &Handle) -> Result<(), Error> {
    let fence = client
        .snapshot()?
        .analytics_privacy_fence()
        .ok_or(Error::Unavailable)?;
    let end = crate::ids::now_millis().max(0) as u64;
    let start = end.saturating_sub(WINDOW_MS);
    let provider = reports::provider_summary(analytics, start, end);
    let terminal = reports::terminal_render(analytics, start, end);
    let tasks = reports::task_states(analytics, start, end);
    let mut publication = PUBLICATION.write().map_err(|_| Error::Unavailable)?;
    if !client.analytics_privacy_current(&fence) {
        return Err(Error::Privacy);
    }
    if publication
        .as_ref()
        .is_none_or(|current| !client.analytics_privacy_current(&current.fence))
    {
        *publication = Some(Publication {
            client: client.clone(),
            fence,
            provider: None,
            terminal: None,
            tasks: None,
        });
    }
    let current = publication.as_mut().ok_or(Error::Unavailable)?;
    let provider = provider.map(|report| current.provider = Some(Arc::new(report)));
    let terminal = terminal.map(|report| current.terminal = report);
    let tasks = tasks.map(|report| current.tasks = Some(Arc::new(report)));
    provider.and(terminal).and(tasks)
}

pub(crate) fn clear() {
    if let Ok(mut publication) = PUBLICATION.write() {
        *publication = None;
    }
}
