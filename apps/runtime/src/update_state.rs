use crate::{
    convert,
    dispatch::{Failure, Invocation},
};
use std::{io::Read, path::Path};
use ycoding_core::{exec, ycoding_schema::update_record::Record};
use ycoding_protocol::v5;

const MANIFEST: &str = ".ycoding/bin/.ycoding-rollback-manifest";
const MANIFEST_LIMIT: u64 = 65_536;

#[derive(Debug, PartialEq, Eq)]
pub struct Recorded {
    pub installed: String,
    pub waiting_for_restart: Option<bool>,
}

pub fn recorded(home: Option<&Path>, running: &str) -> Recorded {
    match home.and_then(installed_target) {
        Some(target) => Recorded {
            waiting_for_restart: Some(target != running),
            installed: target,
        },
        None => Recorded {
            installed: running.into(),
            waiting_for_restart: None,
        },
    }
}

fn installed_target(home: &Path) -> Option<String> {
    let path = home.join(MANIFEST);
    let metadata = std::fs::symlink_metadata(&path).ok()?;
    if !metadata.is_file() || metadata.len() > MANIFEST_LIMIT {
        return None;
    }
    let mut text = String::new();
    std::fs::File::open(path)
        .ok()?
        .take(MANIFEST_LIMIT)
        .read_to_string(&mut text)
        .ok()?;
    let field = |name: &str| {
        text.lines()
            .find_map(|line| line.strip_prefix(name)?.strip_prefix('='))
    };
    if field("schema") != Some("1")
        || field("owner") != Some("ycoding-installer")
        || field("state") != Some("committed")
    {
        return None;
    }
    field("target_version")
        .filter(|version| !version.is_empty() && version.len() <= 64)
        .map(str::to_owned)
}

pub async fn get(
    invocation: Invocation,
    _: v5::UpdateGetRequest,
) -> Result<v5::UpdateGetResult, Failure> {
    let home = invocation
        .core()?
        .roots
        .as_ref()
        .map(|roots| roots.os_home.clone());
    let running = invocation.environment.services.identity.version.clone();
    let version = running.clone();
    let (state, record) = exec::spawn_blocking(move || {
        let record = home
            .as_deref()
            .and_then(|home| Record::read(&home.join(".ycoding/bin")))
            .unwrap_or_default();
        (recorded(home.as_deref(), &version), record)
    })
    .await
    .map_err(|_| Failure::Unavailable("Update state could not be read".into()))?;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis() as u64);
    Ok(v5::UpdateGetResult {
        data: v5::UpdateStatus {
            running: convert::text(&running),
            installed: convert::text(&state.installed),
            available: record.available.as_deref().map(convert::text),
            last_checked_at: record.last_checked_at,
            progress_percent: record.progress(now).map(u64::from),
            waiting_for_restart: state.waiting_for_restart,
            failure: record.failure().map(convert::text),
            rolled_back: record.rolled_back().map(convert::text),
        },
    })
}
