use super::{
    ImageGen,
    input::{self, Operation, Provider, Request},
};
use crate::{
    exec,
    platform::filesystem::mutation,
    process::guardrails,
    resources::attachment_store::{self, MAX_BYTES},
    session::store::Service,
    tools::{
        builtin::filesystem::{Paths, Target},
        context::{Context, policy::LeafPolicy},
        policy::Effect,
        registry::Failure,
    },
};
use std::{
    fs::{self, Metadata},
    io::{ErrorKind, Read},
    sync::Arc,
};
use ycoding_ai::image::Input;
use ycoding_schema::{JsonObject, JsonValue, LosslessString};
use ycoding_store::session::attachment;

fn unavailable() -> Failure {
    Failure::message("The requested image is unavailable in this Session")
}

fn conflict() -> Failure {
    Failure::message("Choose a new file for the image export")
}

fn denied(error: Failure) -> Failure {
    match error {
        Failure::Cancelled => error,
        _ => Failure::message("Image file access was denied"),
    }
}

async fn current(context: &Context) -> Result<(), Failure> {
    if !context.is_current().await || context.cancellation.is_cancelled() {
        return Err(Failure::Cancelled);
    }
    Ok(())
}

fn active(sessions: &Service, context: &Context) -> Result<(), Failure> {
    if context.cancellation.is_cancelled()
        || !sessions
            .get_cached(&context.session_id)
            .map_err(|_| unavailable())?
            .is_some_and(|entry| !entry.archived && entry.removed.is_none())
    {
        return Err(Failure::Cancelled);
    }
    Ok(())
}

fn provider(name: &LosslessString) -> Result<Provider, Failure> {
    match name.as_str() {
        Some("gpt_image") => Ok(Provider::GptImage),
        Some("nano_banana") => Ok(Provider::NanoBanana),
        _ => Err(unavailable()),
    }
}

fn size(bytes: u64, remaining: usize) -> Result<(), Failure> {
    if bytes == 0 || bytes > MAX_BYTES.min(remaining) as u64 {
        return Err(Failure::message(
            "Image references must be nonempty and at most 20 MiB each, 40 MiB total",
        ));
    }
    Ok(())
}

struct Local {
    path: String,
    target: Target,
    identity: Metadata,
    write: Option<guardrails::Reservation>,
    read: Option<guardrails::Reservation>,
}

fn resolve(paths: &Paths, path: &str, write: bool) -> Result<(Target, Metadata), Failure> {
    let target = paths.resolve(path, false).map_err(|_| unavailable())?;
    let canonical = &target.mutation.canonical;
    let storage = paths.data.join("attachments");
    if canonical.to_str().is_none()
        || canonical.starts_with(&storage)
        || fs::canonicalize(&storage).is_ok_and(|root| canonical.starts_with(root))
    {
        return Err(unavailable());
    }
    let mut anchor = canonical.as_path();
    let info = loop {
        match fs::symlink_metadata(anchor) {
            Ok(info) => break info,
            Err(error) if write && error.kind() == ErrorKind::NotFound => {
                anchor = anchor.parent().ok_or_else(unavailable)?;
            }
            Err(_) => return Err(unavailable()),
        }
    };
    if write && anchor != canonical {
        if !info.is_dir() {
            return Err(conflict());
        }
    } else if !info.is_file()
        || !fs::symlink_metadata(paths.directory.join(path)).is_ok_and(|entry| entry.is_file())
    {
        return Err(unavailable());
    }
    Ok((target, info))
}

fn unchanged(before: &Metadata, after: &Metadata) -> bool {
    #[cfg(unix)]
    let same = {
        use std::os::unix::fs::MetadataExt;
        before.dev() == after.dev() && before.ino() == after.ino()
    };
    #[cfg(not(unix))]
    let same = before
        .created()
        .is_ok_and(|time| after.created().ok() == Some(time));
    same && (before.is_dir() && after.is_dir()
        || before.is_file()
            && after.is_file()
            && before.len() == after.len()
            && before
                .modified()
                .is_ok_and(|time| after.modified().ok() == Some(time)))
}

impl Local {
    fn recheck(
        &self,
        paths: &Paths,
        policy: &LeafPolicy,
        context: &Context,
    ) -> Result<(), Failure> {
        let (target, info) = resolve(paths, &self.path, self.write.is_some())?;
        if self.target.external != target.external
            || self.target.mutation != target.mutation
            || !unchanged(&self.identity, &info)
        {
            return Err(Failure::message("Image path changed after authorization"));
        }
        let permitted = |action: &str, resource: &str| {
            matches!(
                policy.permissions.evaluate_effective(
                    &context.session_id,
                    Some(&context.agent),
                    &action.into(),
                    &resource.into(),
                ),
                Ok(Effect::Allow | Effect::Ask)
            )
        };
        let canonical = target.mutation.canonical.to_str().ok_or_else(unavailable)?;
        let allowed = |action: &str, guardrail: &str| {
            permitted(action, &target.mutation.resource)
                && policy
                    .guardrails
                    .evaluate(&guardrails::Input {
                        session_id: context.session_id.clone(),
                        action: guardrail.into(),
                        resources: vec![canonical.into()],
                        metadata: None,
                        skip_review: false,
                        holder: Some(context.invocation_id().clone()),
                        source: Some(context.source.clone()),
                    })
                    .is_ok_and(|evaluation| evaluation.effect != Effect::Deny)
        };
        if self.write.is_some() && !allowed("edit", "file_mutation")
            || self.read.is_some() && !allowed("read", "read")
            || target
                .external
                .is_some_and(|(path, _)| !permitted("external_directory", &path))
        {
            return Err(Failure::message("Image file access was denied"));
        }
        Ok(())
    }

    fn read(&self, remaining: usize) -> Result<Vec<u8>, Failure> {
        size(self.identity.len(), remaining)?;
        let path = &self.target.mutation.canonical;
        let mut options = fs::File::options();
        options.read(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
        }
        let file = options.open(path).map_err(|_| unavailable())?;
        if !unchanged(&self.identity, &file.metadata().map_err(|_| unavailable())?) {
            return Err(unavailable());
        }
        let mut bytes = Vec::with_capacity(self.identity.len() as usize);
        (&file)
            .take(self.identity.len() + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| unavailable())?;
        if bytes.len() as u64 != self.identity.len()
            || !unchanged(
                &self.identity,
                &fs::symlink_metadata(path).map_err(|_| unavailable())?,
            )
            || fs::canonicalize(path).map_err(|_| unavailable())? != *path
        {
            return Err(unavailable());
        }
        Ok(bytes)
    }
}

enum Source {
    Managed(LosslessString),
    Local(Box<Local>),
}

impl ImageGen {
    async fn file_access(
        &self,
        context: &Context,
        target: &Target,
        write: bool,
    ) -> Result<guardrails::Reservation, Failure> {
        self.policy
            .assert(
                context,
                if write { "edit" } else { "read" },
                vec![target.mutation.resource.as_str().into()],
                vec!["*".into()],
                None,
            )
            .await
            .map_err(denied)?;
        let metadata = write.then(|| {
            let mut metadata = JsonObject::new();
            metadata.insert("operation".into(), JsonValue::String("write".into()));
            metadata
        });
        self.policy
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
            .map_err(denied)
    }

    async fn authorize_file(
        &self,
        context: &Context,
        path: &str,
        write: bool,
    ) -> Result<Local, Failure> {
        let paths = self.paths.clone();
        let selected = path.to_owned();
        let (target, identity) = exec::spawn_blocking(move || resolve(&paths, &selected, write))
            .await
            .map_err(|_| unavailable())??;
        target
            .authorize_external(&self.policy, context)
            .await
            .map_err(denied)?;
        let write = if write {
            Some(self.file_access(context, &target, true).await?)
        } else {
            None
        };
        let read = if identity.is_file() {
            Some(self.file_access(context, &target, false).await?)
        } else {
            None
        };
        current(context).await?;
        Ok(Local {
            path: path.to_owned(),
            target,
            identity,
            write,
            read,
        })
    }

    pub(super) async fn sources(
        &self,
        context: &Context,
        request: &Request,
    ) -> Result<(Vec<Input>, Vec<Option<Provider>>), Failure> {
        current(context).await?;
        if request.references.is_empty() {
            return Ok((Vec::new(), Vec::new()));
        }
        let mut sources = Vec::with_capacity(request.references.len());
        for reference in &request.references {
            sources.push(match (&reference.attachment_uri, &reference.path) {
                (Some(uri), None) => Source::Managed(
                    attachment_store::managed_digest(uri)
                        .ok_or_else(unavailable)?
                        .into(),
                ),
                (None, Some(path)) if request.operation != Operation::Save => {
                    Source::Local(Box::new(self.authorize_file(context, path, false).await?))
                }
                _ => return Err(unavailable()),
            });
        }
        let owner = context.clone();
        let sessions = self.sessions.clone();
        let attachments = self.attachments.clone();
        let paths = self.paths.clone();
        let policy = self.policy.clone();
        let result = exec::spawn_blocking(move || {
            let mut inputs = Vec::with_capacity(sources.len());
            let mut origins = Vec::with_capacity(sources.len());
            let mut remaining = 40 * 1024 * 1024;
            for source in sources {
                active(&sessions, &owner)?;
                let (data, mime, origin) = match source {
                    Source::Managed(hash) => {
                        let snapshot = sessions.client.snapshot().map_err(|_| unavailable())?;
                        let id = owner.session_id.as_lossless();
                        let (file, origin) = match attachment::generated(&snapshot, id, &hash)
                            .map_err(|_| unavailable())?
                        {
                            Some((file, name)) => (file, Some(provider(&name)?)),
                            None => (
                                attachment::find(&snapshot, id, &hash)
                                    .map_err(|_| unavailable())?
                                    .ok_or_else(unavailable)?,
                                None,
                            ),
                        };
                        drop(snapshot);
                        size(file.content.bytes.get() as u64, remaining)?;
                        let bytes = attachments.read(&file.content).map_err(|_| unavailable())?;
                        (bytes, Some(file.mime), origin)
                    }
                    Source::Local(local) => {
                        local.recheck(&paths, &policy, &owner)?;
                        let bytes = local.read(remaining)?;
                        let hash = crate::cca::encoding::sha256_hex(&bytes);
                        let origin = sessions
                            .generated_attachment(&owner.session_id, &hash.into())
                            .map_err(|_| unavailable())?
                            .map(|(_, name)| provider(&name))
                            .transpose()?;
                        (bytes, None, origin)
                    }
                };
                let declared = mime
                    .as_ref()
                    .map(|mime| mime.as_str().ok_or_else(unavailable))
                    .transpose()?;
                let picture = input::inspect(&data, declared, false)?;
                remaining -= data.len();
                inputs.push(Input::Bytes {
                    data,
                    media_type: picture.mime.into(),
                });
                origins.push(origin);
            }
            Ok((inputs, origins))
        })
        .await
        .map_err(|_| unavailable())?;
        current(context).await?;
        result
    }

    pub(super) async fn export(
        &self,
        context: &Context,
        path: &str,
        bytes: &[u8],
    ) -> Result<(), Failure> {
        current(context).await?;
        size(bytes.len() as u64, MAX_BYTES)?;
        let local = self.authorize_file(context, path, true).await?;
        let paths = self.paths.clone();
        let policy = self.policy.clone();
        let sessions = self.sessions.clone();
        let files = self.files.clone();
        let owner = context.clone();
        let data = bytes.to_vec();
        let pending = Arc::new(());
        let live = Arc::downgrade(&pending);
        let result = exec::spawn_blocking(move || {
            local.recheck(&paths, &policy, &owner)?;
            active(&sessions, &owner)?;
            if live.upgrade().is_none() {
                return Err(Failure::Cancelled);
            }
            if local.read.is_some() {
                return if local.read(MAX_BYTES)? == data {
                    Ok(())
                } else {
                    Err(conflict())
                };
            }
            files
                .create(&local.target.mutation, &data)
                .map_err(|error| match error {
                    mutation::Error::TargetExists(_) => conflict(),
                    _ => Failure::message("Unable to save the image"),
                })?;
            Ok(())
        })
        .await
        .map_err(|_| Failure::message("Unable to save the image"))?;
        drop(pending);
        current(context).await?;
        result
    }
}
