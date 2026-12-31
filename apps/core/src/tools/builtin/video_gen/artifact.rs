use super::{
    Service, media,
    record::{Job, Stage},
};
use std::path::{Path, PathBuf};

pub struct Artifact {
    pub revision: String,
    pub size: u64,
    pub mime: &'static str,
    pub modified_ms: u64,
    pub bytes: Vec<u8>,
}

pub fn storage_root(data: &Path) -> PathBuf {
    data.join("generated-video")
}

pub(super) fn root(data: &Path, id: &str) -> PathBuf {
    storage_root(data).join(id)
}

pub fn artifact(
    sessions: &Service,
    data: Option<&Path>,
    owner: &str,
    id: &str,
    range: Option<(&str, u64, u32)>,
) -> Result<Artifact, &'static str> {
    const UNAVAILABLE: &str = "video_unavailable";
    let (job_id, part) = id
        .strip_prefix("video:")
        .and_then(|key| key.split_once(':'))
        .filter(|(job, part)| {
            super::input::job_id(job).is_ok() && matches!(*part, "original" | "poster" | "status")
        })
        .ok_or("invalid_handle")?;
    let job = Job::get(sessions, owner, job_id)
        .map_err(|_| UNAVAILABLE)?
        .ok_or(UNAVAILABLE)?;
    let revision = format!("{}:{}:{}", job.id, part, job.revision);
    if let Some((expected, _, length)) = range {
        if expected != revision {
            return Err("stale_revision");
        }
        if length > 524_288 {
            return Err("invalid_range");
        }
    }
    let (mime, size, bytes) = match part {
        "status" => {
            let body = serde_json::to_vec(&job.view()).map_err(|_| UNAVAILABLE)?;
            if body.len() > 8192 {
                return Err(UNAVAILABLE);
            }
            let bytes = if let Some((_, offset, length)) = range {
                let start = usize::try_from(offset).map_err(|_| "invalid_range")?;
                let rest = body.get(start..).ok_or("invalid_range")?;
                rest[..rest.len().min(length as usize)].to_vec()
            } else {
                Vec::new()
            };
            ("application/json", body.len() as u64, bytes)
        }
        _ if job.stage == Stage::Completed => {
            let directory = root(data.ok_or(UNAVAILABLE)?, job_id);
            let descriptor = &job.media.as_ref().ok_or(UNAVAILABLE)?[part];
            let size = descriptor["bytes"].as_u64().ok_or(UNAVAILABLE)?;
            let (_, offset, length) = range.unwrap_or(("", 0, 0));
            if offset > size {
                return Err("invalid_range");
            }
            let bytes = media::read(&directory, part, descriptor, offset, length)
                .map_err(|_| UNAVAILABLE)?;
            if Job::get(sessions, owner, job_id)
                .map_err(|_| UNAVAILABLE)?
                .is_none_or(|current| current.revision != job.revision)
            {
                return Err("stale_revision");
            }
            (
                if part == "original" {
                    "video/mp4"
                } else {
                    "image/jpeg"
                },
                size,
                bytes,
            )
        }
        _ => return Err(UNAVAILABLE),
    };
    Ok(Artifact {
        revision,
        size,
        mime,
        modified_ms: job.updated,
        bytes,
    })
}
