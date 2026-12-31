use super::{VideoGen, input::Input, media, verify};
use crate::{
    cca::encoding,
    exec,
    platform::filesystem::{mutation, normalize},
    process::guardrails,
    resources::{attachment_store, staging},
    session::store::Service,
    tools::{
        builtin::{
            filesystem::{Paths, Target, same_directory},
            image_gen,
        },
        context::{Context, policy::LeafPolicy},
        policy::Effect,
        registry::Failure,
    },
};
use openssl::base64::encode_block;
use serde_json::Value;
use std::{
    fs::{self, File, Metadata},
    io::{self, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use ycoding_schema::{
    JsonObject, JsonValue, LosslessString, agent, location, prompt::FileAttachment, session,
    tool_invocation,
};
use ycoding_store::session::attachment;

const MAX_VIDEO: u64 = 128 * 1024 * 1024;
const MAX_CHUNK: usize = 147_456;

fn unavailable() -> Failure {
    Failure::message("The selected media is unavailable or changed in this Session")
}

fn denied() -> Failure {
    Failure::message("Access to the selected video input or destination was denied")
}

fn permission_error(error: Failure) -> Failure {
    match error {
        Failure::Cancelled => error,
        _ => denied(),
    }
}

fn conflict() -> Failure {
    Failure::message("Choose a new .mp4 destination or retry saving the same original")
}

async fn current(context: &Context) -> Result<(), Failure> {
    if context.cancellation.is_cancelled() || !context.is_current().await {
        return Err(Failure::Cancelled);
    }
    Ok(())
}

async fn blocking<T: Send + 'static>(
    context: &Context,
    job: impl FnOnce(&Context, &dyn Fn() -> bool) -> Result<T, Failure> + Send + 'static,
) -> Result<T, Failure> {
    current(context).await?;
    let pending = Arc::new(());
    let live = Arc::downgrade(&pending);
    let owner = context.clone();
    let result = exec::spawn_blocking(move || {
        let stopped = || owner.cancellation.is_cancelled() || live.strong_count() == 0;
        if stopped() {
            return Err(Failure::Cancelled);
        }
        job(&owner, &stopped)
    })
    .await
    .map_err(|_| unavailable())?;
    drop(pending);
    current(context).await?;
    result
}

struct Owner {
    session_id: session::Id,
    agent: agent::Id,
    source: tool_invocation::Source,
    invocation_id: LosslessString,
    action: &'static str,
    sessions: Service,
    policy: Arc<LeafPolicy>,
    location: location::Ref,
}

impl Owner {
    async fn bind(
        tool: &VideoGen,
        context: &Context,
        action: &'static str,
    ) -> Result<Self, Failure> {
        let sessions = tool.sessions.clone();
        let directory = tool.paths.directory.clone();
        let policy = tool.policy.clone();
        blocking(context, move |context, _| {
            let entry = sessions
                .get_cached(&context.session_id)
                .map_err(|_| unavailable())?
                .ok_or_else(unavailable)?;
            let location = &entry.info.location;
            if context.assistant().is_none()
                || context.invocation_id().is_empty()
                || entry.archived
                || entry.removed.is_some()
                || entry.info.scope != session::Scope::Bound
                || !same_directory(
                    &directory,
                    Path::new(
                        location
                            .directory
                            .as_lossless()
                            .as_str()
                            .ok_or_else(unavailable)?,
                    ),
                )
            {
                return Err(unavailable());
            }
            let owner = Self {
                session_id: context.session_id.clone(),
                agent: context.agent.clone(),
                source: context.source.clone(),
                invocation_id: context.invocation_id.clone(),
                action,
                sessions,
                policy,
                location: location.clone(),
            };
            owner.active(context)?;
            Ok(owner)
        })
        .await
    }

    fn active(&self, context: &Context) -> Result<(), Failure> {
        if self.session_id != context.session_id
            || self.source != context.source
            || self.invocation_id != context.invocation_id
            || self.agent != context.agent
        {
            return Err(unavailable());
        }
        if context.cancellation.is_cancelled()
            || !self
                .sessions
                .get_cached(&context.session_id)
                .map_err(|_| unavailable())?
                .is_some_and(|entry| {
                    !entry.archived
                        && entry.removed.is_none()
                        && entry.info.scope == session::Scope::Bound
                        && entry.info.location == self.location
                })
        {
            return Err(Failure::Cancelled);
        }
        if !self.allowed("video_gen", self.action, "video_gen", self.action) {
            return Err(denied());
        }
        Ok(())
    }

    fn permitted(&self, action: &str, resource: &str) -> bool {
        matches!(
            self.policy.permissions.evaluate_effective(
                &self.session_id,
                Some(&self.agent),
                &action.into(),
                &resource.into()
            ),
            Ok(Effect::Allow | Effect::Ask)
        )
    }

    fn allowed(&self, action: &str, resource: &str, guard: &str, guard_resource: &str) -> bool {
        self.permitted(action, resource)
            && self
                .policy
                .guardrails
                .evaluate(&guardrails::Input {
                    session_id: self.session_id.clone(),
                    action: guard.into(),
                    resources: vec![guard_resource.into()],
                    metadata: None,
                    skip_review: false,
                    holder: Some(self.invocation_id.clone()),
                    source: Some(self.source.clone()),
                })
                .is_ok_and(|result| result.effect != Effect::Deny)
    }
}

fn attached(
    sessions: &Service,
    context: &Context,
    hash: &LosslessString,
) -> Result<FileAttachment, Failure> {
    let snapshot = sessions.client.snapshot().map_err(|_| unavailable())?;
    attachment::find(&snapshot, context.session_id.as_lossless(), hash)
        .map_err(|_| unavailable())?
        .ok_or_else(unavailable)
}

#[cfg(unix)]
fn same(before: &Metadata, after: &Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    before.dev() == after.dev()
        && before.ino() == after.ino()
        && (before.is_dir() && after.is_dir()
            || before.is_file()
                && after.is_file()
                && before.nlink() == 1
                && after.nlink() == 1
                && before.len() == after.len()
                && before.mtime() == after.mtime()
                && before.mtime_nsec() == after.mtime_nsec()
                && before.ctime() == after.ctime()
                && before.ctime_nsec() == after.ctime_nsec())
}

#[cfg(not(unix))]
fn same(_: &Metadata, _: &Metadata) -> bool {
    false
}

fn unchanged(path: &Path, identity: &Metadata) -> Result<(), Failure> {
    if !fs::symlink_metadata(path).is_ok_and(|now| same(identity, &now))
        || !fs::canonicalize(path).is_ok_and(|canonical| canonical == path)
    {
        return Err(unavailable());
    }
    Ok(())
}

#[cfg(unix)]
fn open(path: &Path, identity: &Metadata) -> Result<File, Failure> {
    use crate::resources::staging::unix::{DIR, FLAGS, open_at};
    use std::{
        ffi::CString,
        os::{fd::AsRawFd, unix::ffi::OsStrExt},
        path::Component,
    };
    let mut file = File::open("/").map_err(|_| unavailable())?;
    let mut segments = path.components().peekable();
    if segments.next() != Some(Component::RootDir) {
        return Err(unavailable());
    }
    while let Some(segment) = segments.next() {
        let Component::Normal(name) = segment else {
            return Err(unavailable());
        };
        let part = CString::new(name.as_bytes()).map_err(|_| unavailable())?;
        file = open_at(
            file.as_raw_fd(),
            &part,
            if segments.peek().is_some() {
                DIR
            } else {
                FLAGS
            },
        )
        .map_err(|_| unavailable())?;
    }
    if !identity.is_file() || !same(identity, &file.metadata().map_err(|_| unavailable())?) {
        return Err(unavailable());
    }
    Ok(file)
}

#[cfg(not(unix))]
fn open(_: &Path, _: &Metadata) -> Result<File, Failure> {
    Err(unavailable())
}

struct Local {
    target: Target,
    paths: Arc<Paths>,
    selected: String,
    anchor: PathBuf,
    identity: Metadata,
    write: Option<guardrails::Reservation>,
    read: Option<guardrails::Reservation>,
}

fn resolve(paths: &Paths, path: &str, save: bool) -> Result<(Target, PathBuf, Metadata), Failure> {
    if path.split(['/', '\\']).any(|part| part == "..") || path.chars().any(char::is_control) {
        return Err(unavailable());
    }
    let target = paths.resolve(path, false).map_err(|_| unavailable())?;
    let canonical = &target.mutation.canonical;
    if canonical.to_str().is_none()
        || *canonical != normalize(&paths.directory.join(path))
        || canonical.starts_with(normalize(&paths.data))
        || fs::canonicalize(&paths.data).is_ok_and(|root| canonical.starts_with(root))
    {
        return Err(unavailable());
    }
    let mut anchor = canonical.clone();
    let identity = loop {
        match fs::symlink_metadata(&anchor) {
            Ok(info) => break info,
            Err(e) if save && e.kind() == io::ErrorKind::NotFound && anchor.pop() => (),
            Err(_) => return Err(unavailable()),
        }
    };
    if !(anchor == *canonical && identity.is_file()
        || save && anchor != *canonical && identity.is_dir())
    {
        return Err(unavailable());
    }
    unchanged(&anchor, &identity)?;
    Ok((target, anchor, identity))
}

async fn grant(
    policy: &LeafPolicy,
    context: &Context,
    target: &Target,
    write: bool,
) -> Result<guardrails::Reservation, Failure> {
    policy
        .assert(
            context,
            if write { "edit" } else { "read" },
            vec![target.mutation.resource.as_str().into()],
            vec!["*".into()],
            None,
        )
        .await
        .map_err(permission_error)?;
    let metadata = write.then(|| {
        let mut fields = JsonObject::new();
        fields.insert("operation".into(), JsonValue::String("write".into()));
        fields
    });
    policy
        .reserve(
            context,
            if write { "file_mutation" } else { "read" },
            vec![
                target
                    .mutation
                    .canonical
                    .to_str()
                    .ok_or_else(unavailable)?
                    .into(),
            ],
            metadata,
        )
        .await
        .map_err(permission_error)
}

impl Local {
    async fn authorize(
        owner: &Owner,
        context: &Context,
        paths: Arc<Paths>,
        path: &str,
        save: bool,
    ) -> Result<Self, Failure> {
        let selected = path.to_owned();
        let (target, anchor, identity, paths, selected) = blocking(context, move |_, _| {
            let (target, anchor, identity) = resolve(&paths, &selected, save)?;
            Ok((target, anchor, identity, paths, selected))
        })
        .await?;
        target
            .authorize_external(&owner.policy, context)
            .await
            .map_err(permission_error)?;
        let write = if save {
            Some(grant(&owner.policy, context, &target, true).await?)
        } else {
            None
        };
        let read = if identity.is_file() {
            Some(grant(&owner.policy, context, &target, false).await?)
        } else {
            None
        };
        Ok(Self {
            target,
            paths,
            selected,
            anchor,
            identity,
            write,
            read,
        })
    }

    fn permitted(&self, owner: &Owner) -> bool {
        let target = &self.target.mutation;
        let Some(path) = target.canonical.to_str() else {
            return false;
        };
        self.target
            .external
            .as_ref()
            .is_none_or(|(resource, _)| owner.permitted("external_directory", resource))
            && (self.read.is_none() || owner.allowed("read", &target.resource, "read", path))
            && (self.write.is_none()
                || owner.allowed("edit", &target.resource, "file_mutation", path))
    }

    fn recheck(&self, owner: &Owner) -> Result<(), Failure> {
        if !self.permitted(owner) {
            return Err(denied());
        }
        unchanged(&self.anchor, &self.identity)?;
        if self.identity.is_dir()
            && !matches!(fs::symlink_metadata(&self.target.mutation.canonical), Err(e) if e.kind() == io::ErrorKind::NotFound)
        {
            return Err(conflict());
        }
        Ok(())
    }

    fn resolved(&self, owner: &Owner) -> Result<(), Failure> {
        let (now, _, _) = resolve(&self.paths, &self.selected, self.write.is_some())?;
        if now.mutation != self.target.mutation || now.external != self.target.external {
            return Err(unavailable());
        }
        self.recheck(owner)
    }
}

struct Managed {
    path: PathBuf,
    identity: Metadata,
    receipt: FileAttachment,
}

enum Selection {
    Local(Box<Local>),
    Managed(Box<Managed>),
}

impl Selection {
    fn check(&self, owner: &Owner, context: &Context) -> Result<(), Failure> {
        owner.active(context)?;
        match self {
            Self::Local(file) => file.recheck(owner),
            Self::Managed(file) => {
                let receipt = attached(&owner.sessions, context, &file.receipt.content.digest.0)?;
                if receipt.content != file.receipt.content || receipt.mime != file.receipt.mime {
                    return Err(unavailable());
                }
                unchanged(&file.path, &file.identity)
            }
        }
    }

    fn verify_digest(&self, digest: &str) -> Result<(), Failure> {
        if let Self::Managed(file) = self
            && file.receipt.content.digest.0.as_str() != Some(digest)
        {
            return Err(unavailable());
        }
        Ok(())
    }
}

struct Temporary(staging::Stage);

impl Drop for Temporary {
    fn drop(&mut self) {
        let path = &self.0.path;
        if let Ok(meta) = self.0.file.metadata()
            && unchanged(path, &meta).is_ok()
            && fs::remove_file(path).is_ok()
            && let Some(parent) = path.parent()
        {
            let _ = fs::remove_dir(parent);
        }
    }
}

enum Body {
    Image(Vec<u8>),
    Video(Mutex<File>),
}

struct Selected {
    owner: Owner,
    selection: Selection,
    body: Body,
}

pub(super) struct Source {
    pub(super) mime: String,
    pub(super) digest: String,
    pub(super) bytes: u64,
    pub(super) duration_ms: u64,
    selected: Arc<Selected>,
}

fn video(
    mut source: File,
    bytes: u64,
    selection: &Selection,
    stopped: &dyn Fn() -> bool,
) -> Result<(Body, String, u64), Failure> {
    let parent = fs::canonicalize(std::env::temp_dir()).map_err(|_| unavailable())?;
    let name = crate::platform::identifier("ycoding-video-").map_err(|_| unavailable())?;
    let mut stage = Temporary(staging::Stage::create(&parent, &name).map_err(|_| unavailable())?);
    let deadline = Instant::now() + Duration::from_secs(60);
    let mut remaining = bytes;
    let mut buf = vec![0; 64 * 1024];
    let mut hash = ring::digest::Context::new(&ring::digest::SHA256);
    while remaining > 0 {
        if stopped() {
            return Err(Failure::Cancelled);
        }
        if Instant::now() >= deadline {
            return Err(unavailable());
        }
        let n = buf.len().min(remaining as usize);
        source
            .read_exact(&mut buf[..n])
            .map_err(|_| unavailable())?;
        hash.update(&buf[..n]);
        stage
            .0
            .file
            .write_all(&buf[..n])
            .map_err(|_| unavailable())?;
        remaining -= n as u64;
    }
    let digest = encoding::hex(hash.finish().as_ref());
    selection.verify_digest(&digest)?;
    let identity = stage.0.file.metadata().map_err(|_| unavailable())?;
    let checked =
        verify::inspect(&stage.0.path, &verify::Expected::default(), stopped).map_err(|error| {
            if error == "cancelled" {
                Failure::Cancelled
            } else {
                unavailable()
            }
        })?;
    if checked.bytes != bytes || checked.digest != digest {
        return Err(unavailable());
    }
    let pinned = open(&stage.0.path, &identity)?;
    fs::remove_file(&stage.0.path).map_err(|_| unavailable())?;
    fs::remove_dir(stage.0.path.parent().ok_or_else(unavailable)?).map_err(|_| unavailable())?;
    Ok((
        Body::Video(Mutex::new(pinned)),
        checked.digest,
        checked.duration_ms,
    ))
}

impl Source {
    pub(super) async fn chunk(
        &self,
        context: &Context,
        offset: u64,
        length: usize,
    ) -> Result<String, Failure> {
        if !(1..=MAX_CHUNK).contains(&length)
            || offset
                .checked_add(length as u64)
                .is_none_or(|end| end > self.bytes)
        {
            return Err(Failure::message("Invalid video upload range"));
        }
        let selected = self.selected.clone();
        blocking(context, move |context, stopped| {
            selected.selection.check(&selected.owner, context)?;
            let encoded = match &selected.body {
                Body::Image(data) => encode_block(
                    data.get(offset as usize..offset as usize + length)
                        .ok_or_else(unavailable)?,
                ),
                Body::Video(file) => {
                    let mut file = file.lock().map_err(|_| unavailable())?;
                    let mut data = vec![0; length];
                    file.seek(SeekFrom::Start(offset))
                        .map_err(|_| unavailable())?;
                    file.read_exact(&mut data).map_err(|_| unavailable())?;
                    encode_block(&data)
                }
            };
            if stopped() {
                return Err(Failure::Cancelled);
            }
            selected.selection.check(&selected.owner, context)?;
            Ok(encoded)
        })
        .await
    }
}

pub(super) struct Destination {
    owner: Owner,
    local: Local,
    existing: Option<(String, u64)>,
}

impl VideoGen {
    pub(super) async fn source(&self, context: &Context, input: &Input) -> Result<Source, Failure> {
        let is_video = match input.role.as_str() {
            "source" => true,
            "first" | "last" | "reference" => false,
            _ => return Err(unavailable()),
        };
        let owner = Owner::bind(self, context, "flow").await?;
        let selection = match (&input.path, &input.attachment_uri, &input.job_id) {
            (Some(path), None, None) => Selection::Local(Box::new(
                Local::authorize(&owner, context, self.paths.clone(), path, false).await?,
            )),
            (None, Some(uri), None) => {
                let hash: LosslessString = attachment_store::managed_digest(uri)
                    .ok_or_else(unavailable)?
                    .into();
                let sessions = self.sessions.clone();
                let attachments = self.attachments.clone();
                let managed = blocking(context, move |context, _| {
                    let receipt = attached(&sessions, context, &hash)?;
                    let path = attachments
                        .absolute_path(&receipt.content)
                        .map_err(|_| unavailable())?;
                    let identity = fs::symlink_metadata(&path).map_err(|_| unavailable())?;
                    if receipt.content.bytes.get() as u64 != identity.len() {
                        return Err(unavailable());
                    }
                    Ok(Managed {
                        path,
                        identity,
                        receipt,
                    })
                })
                .await?;
                Selection::Managed(Box::new(managed))
            }
            _ => return Err(unavailable()),
        };
        blocking(context, move |context, stopped| {
            selection.check(&owner, context)?;
            let (path, identity, declared) = match &selection {
                Selection::Local(local) => {
                    local.resolved(&owner)?;
                    (&local.anchor, &local.identity, None)
                }
                Selection::Managed(file) => (
                    &file.path,
                    &file.identity,
                    Some(file.receipt.mime.as_str().ok_or_else(unavailable)?),
                ),
            };
            let bytes = identity.len();
            let maximum = if is_video {
                MAX_VIDEO
            } else {
                attachment_store::MAX_BYTES as u64
            };
            if !(1..=maximum).contains(&bytes) {
                return Err(unavailable());
            }
            let mut file = open(path, identity)?;
            let (body, mime, digest, duration_ms) = if is_video {
                if declared.is_some_and(|mime| mime != "video/mp4") {
                    return Err(unavailable());
                }
                let (body, digest, duration) = video(file, bytes, &selection, stopped)?;
                (body, "video/mp4", digest, duration)
            } else {
                let mut data = vec![0; bytes as usize];
                for chunk in data.chunks_mut(64 * 1024) {
                    if stopped() {
                        return Err(Failure::Cancelled);
                    }
                    file.read_exact(chunk).map_err(|_| unavailable())?;
                }
                let digest = encoding::sha256_hex(&data);
                selection.verify_digest(&digest)?;
                let picture = image_gen::input::inspect(&data, declared, false)?;
                (Body::Image(data), picture.mime, digest, 0)
            };
            selection.check(&owner, context)?;
            Ok(Source {
                mime: mime.into(),
                digest,
                bytes,
                duration_ms,
                selected: Arc::new(Selected {
                    owner,
                    selection,
                    body,
                }),
            })
        })
        .await
    }

    pub(super) async fn destination(
        &self,
        context: &Context,
        path: &str,
    ) -> Result<Destination, Failure> {
        if Path::new(path).extension().and_then(|ext| ext.to_str()) != Some("mp4") {
            return Err(conflict());
        }
        let owner = Owner::bind(self, context, "save").await?;
        let local = Local::authorize(&owner, context, self.paths.clone(), path, true).await?;
        blocking(context, move |context, _| {
            owner.active(context)?;
            local.resolved(&owner)?;
            let existing = local
                .read
                .as_ref()
                .map(|_| media::digest(&local.anchor).map_err(|_| conflict()))
                .transpose()?;
            owner.active(context)?;
            local.recheck(&owner)?;
            Ok(Destination {
                owner,
                local,
                existing,
            })
        })
        .await
    }

    pub(super) async fn export(
        &self,
        context: &Context,
        destination: Destination,
        root: PathBuf,
        original: Value,
    ) -> Result<(), Failure> {
        let files = self.files.clone();
        blocking(context, move |context, stopped| {
            let Destination {
                owner,
                local,
                existing,
            } = destination;
            owner.active(context)?;
            if existing
                .is_some_and(|(hash, size)| original["digest"] != hash || original["bytes"] != size)
            {
                return Err(conflict());
            }
            let target = &local.target.mutation;
            let aborted =
                || stopped() || owner.active(context).is_err() || !local.permitted(&owner);
            let error =
                || mutation::Error::Io(io::Error::other("Unable to save the selected video"));
            let saved = files.locked(target, || {
                if stopped() || owner.active(context).is_err() || local.resolved(&owner).is_err() {
                    return Err(error());
                }
                media::export(&root, &original, &target.canonical, &aborted).map_err(|_| error())
            });
            owner.active(context)?;
            if !local.permitted(&owner) {
                return Err(denied());
            }
            saved.map_err(|_| {
                Failure::message(
                    "Could not save the original video. Retry saving it to a new .mp4 destination.",
                )
            })
        })
        .await
    }
}
