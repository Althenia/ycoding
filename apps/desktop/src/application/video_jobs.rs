use super::*;
use crate::{
    artifact::{
        ArtifactErrorKind, READ_CHUNK_BYTES, ReadRequest, ResolveRequest, ResolvedArtifact,
    },
    video::{Command, Owner, Prepared, Receipt, Selection, Status},
};

const INVALID: &str = "Video unavailable. Check its status in the original Session.";
const LOST: &str = "Video access unavailable. Reopen this Session to check access.";
const CHANGED: &str = "Video changed. Refresh its status.";
const LIMIT: usize = 8;

pub(super) struct Watch {
    owner: Owner,
    token: u64,
    task: AbortHandle,
}

pub(super) fn retire(workspace: &Workspace, snapshot: &Snapshot, view: &mut View) {
    if view.videos.is_empty() {
        return;
    }
    let revision = workspace.revision();
    let mut state = lock(snapshot);
    view.videos.retain(|id, watch| {
        if revision == Some(watch.owner.revision)
            && view.selected.as_ref() == Some(&watch.owner.session)
            && watch.owner.record(&state).is_some()
        {
            return true;
        }
        watch.task.abort();
        snapshot.edit(&mut state).chat.videos.jobs.remove(id);
        false
    });
}

pub(super) fn handle(
    workspace: &Workspace,
    snapshot: &Snapshot,
    view: &mut View,
    jobs: &mut JoinSet<Job>,
    command: Command,
) {
    let refresh = matches!(&command, Command::Refresh(..));
    let (owner, token) = match command {
        Command::Watch(owner, token) | Command::Refresh(owner, token) => (owner, token),
        Command::Leave(owner, token) => {
            if view
                .videos
                .get(&owner.id)
                .is_some_and(|watch| watch.owner == owner && watch.token == token)
                && let Some(watch) = view.videos.remove(&owner.id)
            {
                watch.task.abort();
                update(snapshot, |state| {
                    state.chat.videos.jobs.remove(&owner.id);
                });
            }
            return;
        }
        Command::Save(selection, path) => {
            save(workspace, snapshot, view, jobs, selection, path);
            return;
        }
        _ => return,
    };
    if workspace.revision() != Some(owner.revision)
        || view.selected.as_ref() != Some(&owner.session)
    {
        return;
    }
    let Some(initial) = owner.record(&lock(snapshot)).cloned() else {
        return;
    };
    if let Some(watch) = view.videos.get(&owner.id) {
        if refresh && (watch.owner != owner || watch.token != token)
            || !refresh && (token < watch.token || token == watch.token && owner == watch.owner)
            || lock(snapshot)
                .chat
                .videos
                .jobs
                .get(&owner.id)
                .is_some_and(|p| p.saving)
        {
            return;
        }
        watch.task.abort();
    } else if refresh || view.videos.len() >= LIMIT {
        return;
    }
    let id = owner.id.clone();
    let mut prepared = Prepared::new(owner.clone(), initial);
    prepared.token = token;
    update(snapshot, |state| {
        if let Some(previous) = owner.prepared(state) {
            prepared.job = previous.job.clone();
        }
        state.chat.videos.jobs.insert(id.clone(), prepared.clone());
    });
    let snapshot = snapshot.clone();
    let workspace = workspace.clone();
    let task = jobs.spawn(async move {
        observe(&workspace, &snapshot, prepared).await;
        Job::Video
    });
    view.videos.insert(id, Watch { owner, token, task });
}

fn save(
    workspace: &Workspace,
    snapshot: &Snapshot,
    view: &mut View,
    jobs: &mut JoinSet<Job>,
    selection: Selection,
    path: PathBuf,
) {
    let owner = &selection.owner;
    if !path.is_absolute()
        || workspace.revision() != Some(owner.revision)
        || view.selected.as_ref() != Some(&owner.session)
    {
        return;
    }
    let Some(watch) = view.videos.get_mut(&owner.id) else {
        return;
    };
    let source = {
        let state = lock(snapshot);
        let Some(held) = selection
            .current(&state)
            .filter(|p| !p.saving && p.token == watch.token)
        else {
            return;
        };
        let Some(source) = held.source.as_ref().filter(|s| s.current(&state)) else {
            return;
        };
        source.clone()
    };
    update(snapshot, |s| {
        if let Some(held) = s.chat.videos.jobs.get_mut(&owner.id) {
            held.notice = Some("Saving original…");
            held.saving = true;
        }
    });
    let snapshot = snapshot.clone();
    let workspace = workspace.clone();
    watch.task = jobs.spawn(async move {
        let result = save_artifact_original(
            &workspace,
            source.revision,
            &source.session_id,
            &source.target,
            path,
            Some((&snapshot, &selection)),
        )
        .await;
        update(&snapshot, |state| {
            if selection.current(state).is_some()
                && let Some(held) = state.chat.videos.jobs.get_mut(&selection.owner.id)
            {
                held.saving = false;
                held.notice = Some(match result {
                    Ok(_) => "Saved original",
                    Err(error)
                        if matches!(
                            error.kind,
                            ArtifactErrorKind::Denied
                                | ArtifactErrorKind::Expired
                                | ArtifactErrorKind::Missing
                                | ArtifactErrorKind::Changed
                        ) =>
                    {
                        invalidate(held, Some(error));
                        "Save failed"
                    }
                    Err(_) => "Save failed. Choose a new destination and retry.",
                });
            }
        });
        Job::Video
    });
}

struct Read<'a> {
    workspace: &'a Workspace,
    snapshot: &'a Snapshot,
    owner: &'a Owner,
    token: u64,
}

pub(super) fn invalidate(held: &mut Prepared, reason: Option<crate::artifact::ArtifactError>) {
    held.source = None;
    held.poster = None;
    held.saving = false;
    held.notice = None;
    held.error = Some(reason.map_or(CHANGED, error));
}

fn error(err: crate::artifact::ArtifactError) -> &'static str {
    match err.kind {
        ArtifactErrorKind::Denied | ArtifactErrorKind::Missing | ArtifactErrorKind::Expired => LOST,
        ArtifactErrorKind::Changed => CHANGED,
        _ => INVALID,
    }
}

impl Read<'_> {
    fn check(&self) -> Result<(), &'static str> {
        if self.workspace.revision() != Some(self.owner.revision)
            || self
                .owner
                .prepared(&lock(self.snapshot))
                .is_none_or(|p| p.token != self.token)
        {
            return Err(LOST);
        }
        Ok(())
    }

    async fn resolve(
        &self,
        part: &str,
        mime: &str,
        size: Option<u64>,
    ) -> Result<ResolvedArtifact, &'static str> {
        self.check()?;
        let id = format!("video:{}:{part}", self.owner.id);
        let resolved = self
            .workspace
            .artifact_resolve(
                self.owner.revision,
                &ResolveRequest {
                    session_id: self.owner.session.clone(),
                    artifact_id: Some(id.clone()),
                    path: None,
                    subpath: None,
                },
            )
            .await
            .map_err(error)?;
        self.check()?;
        let kind = match part {
            "status" => "json",
            "original" => "video",
            "poster" => "image",
            _ => return Err(INVALID),
        };
        if resolved.status != "ready"
            || resolved.owner_session_id != self.owner.session
            || resolved.artifact_id != id
            || resolved.resolved_path != id
            || resolved.mime != mime
            || resolved.kind != kind
            || resolved.revision.is_empty()
            || resolved.revision.len() > 256
            || !resolved.actions.iter().any(|action| action == "preview")
            || part != "status" && !resolved.actions.iter().any(|action| action == "download")
            || match size {
                Some(bytes) => bytes != resolved.size,
                None => !(1..=8192).contains(&resolved.size),
            }
        {
            return Err(INVALID);
        }
        Ok(resolved)
    }

    async fn body(&self, source: &ResolvedArtifact) -> Result<Vec<u8>, &'static str> {
        let mut bytes = Vec::with_capacity(source.size as usize);
        while (bytes.len() as u64) < source.size {
            self.check()?;
            let offset = bytes.len() as u64;
            let length = (source.size - offset).min(u64::from(READ_CHUNK_BYTES)) as u32;
            let response = self
                .workspace
                .artifact_read(
                    self.owner.revision,
                    &ReadRequest {
                        session_id: self.owner.session.clone(),
                        path: source.resolved_path.clone(),
                        resource: None,
                        artifact_id: Some(source.artifact_id.clone()),
                        expected_revision: Some(source.revision.clone()),
                        offset,
                        length,
                    },
                )
                .await
                .map_err(error)?;
            self.check()?;
            if response.size != source.size
                || response.data.len() != length as usize
                || response.revision.as_ref() != Some(&source.revision)
                || response.mime.as_ref() != Some(&source.mime)
            {
                return Err(CHANGED);
            }
            bytes.extend_from_slice(&response.data);
        }
        Ok(bytes)
    }

    async fn next(&self, previous: &Receipt) -> Result<Prepared, &'static str> {
        let status = self.resolve("status", "application/json", None).await?;
        let raw: Value = serde_json::from_slice(&self.body(&status).await?).map_err(|_| INVALID)?;
        let job = Receipt::parse(&raw).ok_or(INVALID)?;
        if !job.follows(previous) {
            return Err(CHANGED);
        }
        let mut prepared = Prepared::new(self.owner.clone(), job);
        prepared.token = self.token;
        if prepared.job.stage == Status::Completed {
            let original = prepared.job.original.as_ref().ok_or(INVALID)?;
            let poster = prepared.job.poster.as_ref().ok_or(INVALID)?;
            let clip = self
                .resolve("original", "video/mp4", Some(original.bytes))
                .await?;
            let jpeg = self
                .resolve("poster", "image/jpeg", Some(poster.bytes))
                .await?;
            let data = self.body(&jpeg).await?;
            if !data.ends_with(&[0xff, 0xd9])
                || ui::jpeg_dimensions(&data)
                    .is_none_or(|(w, h)| !(1..=1024).contains(&w) || !(1..=1024).contains(&h))
                || crate::video::digest(&data) != poster.digest
            {
                return Err(INVALID);
            }
            prepared.poster = Some(data.into());
            prepared.source = Some(prepared.selection().media(clip.size, clip.revision));
        }
        Ok(prepared)
    }
}

async fn observe(workspace: &Workspace, snapshot: &Snapshot, mut held: Prepared) {
    let owner = held.owner.clone();
    let read = Read {
        workspace,
        snapshot,
        owner: &owner,
        token: held.token,
    };
    let mut delay = 2;
    loop {
        let result = crate::runtime::timeout(Duration::from_secs(30), read.next(&held.job))
            .await
            .unwrap_or(Err(INVALID));
        let next = result.unwrap_or_else(|reason| Prepared {
            error: Some(reason),
            ..held.clone()
        });
        {
            let revision = workspace.revision();
            let mut state = lock(snapshot);
            let Some(current) = state.chat.videos.jobs.get(&owner.id) else {
                return;
            };
            if current.owner != owner || current.token != held.token {
                return;
            }
            if revision != Some(owner.revision) || owner.prepared(&state).is_none() {
                snapshot.edit(&mut state).chat.videos.jobs.remove(&owner.id);
                return;
            }
            if next != held {
                snapshot
                    .edit(&mut state)
                    .chat
                    .videos
                    .jobs
                    .insert(owner.id.clone(), next.clone());
                delay = 2;
            }
            held = next;
        }
        if held.error.is_some() || !held.job.stage.active() {
            return;
        }
        crate::runtime::sleep(Duration::from_secs(delay)).await;
        delay = (delay * 2).min(10);
    }
}
