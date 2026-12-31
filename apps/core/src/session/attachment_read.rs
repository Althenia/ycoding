use super::store::Service;
use crate::resources::attachment_store;
use ycoding_schema::{LosslessString, prompt::FileAttachment, session};
use ycoding_store::{Error, session::attachment};

pub const MAX_READ_BYTES: i64 = 10 * 1024 * 1024;

pub struct Read {
    pub mime: LosslessString,
    pub bytes: Vec<u8>,
}

#[derive(Debug)]
pub enum ReadError {
    InvalidDigest,
    SessionNotFound,
    NotFound,
    TooLarge,
    Store(Error),
}

impl Service {
    pub fn generated_attachment(
        &self,
        id: &session::Id,
        digest: &LosslessString,
    ) -> Result<Option<(FileAttachment, LosslessString)>, ReadError> {
        let snapshot = self.client.snapshot().map_err(ReadError::Store)?;
        attachment::generated(&snapshot, id.as_lossless(), digest).map_err(ReadError::Store)
    }

    pub fn attachment_read(
        &self,
        attachments: &attachment_store::Store,
        id: &session::Id,
        digest: &LosslessString,
    ) -> Result<Read, ReadError> {
        if !digest.as_str().is_some_and(|digest| {
            digest.len() == 64
                && digest
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        }) {
            return Err(ReadError::InvalidDigest);
        }
        self.get_cached(id)
            .map_err(ReadError::Store)?
            .ok_or(ReadError::SessionNotFound)?;
        let snapshot = self.client.snapshot().map_err(ReadError::Store)?;
        let file = attachment::find(&snapshot, id.as_lossless(), digest)
            .map_err(ReadError::Store)?
            .ok_or(ReadError::NotFound)?;
        if file.content.bytes.get() > MAX_READ_BYTES
            && (file.content.bytes.get() > attachment_store::MAX_BYTES as i64
                || attachment::generated(&snapshot, id.as_lossless(), digest)
                    .map_err(ReadError::Store)?
                    .is_none())
        {
            return Err(ReadError::TooLarge);
        }
        drop(snapshot);
        let bytes = attachments.read(&file.content).map_err(|error| {
            tracing::warn!(reason = %error, "Managed Session attachment unavailable");
            ReadError::NotFound
        })?;
        Ok(Read {
            mime: file.mime,
            bytes,
        })
    }
}
