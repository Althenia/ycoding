use super::{sources::Minutes, store::MeetingDatabase};
use crate::exec;
use openssl::base64::{decode_block, encode_block};
use ring::digest::{Context, SHA256};
use serde_json::Value;

const CHUNK: usize = 524_288;
const MAXIMUM: usize = 16 * 1024 * 1024;
const UPDATE: &str = "Update YMinutes to preview this media. Saved text is still available.";
const CHANGED: &str = "Evidence changed or is no longer available. Refresh the meeting.";
const INVALID: &str = "This media preview could not be verified. Saved text is still available.";
static TRANSFERS: async_lock::Semaphore = async_lock::Semaphore::new(4);

pub struct Media {
    pub handle: String,
    pub preview: Option<Preview>,
}

pub struct Preview {
    pub revision: u64,
    pub mime: String,
    pub sha256: String,
    pub data: Vec<u8>,
}

struct Descriptor<'a> {
    size: usize,
    sha256: &'a str,
    mime: &'a str,
}

impl<'a> Descriptor<'a> {
    fn parse(value: &'a Value, action: &str) -> Result<Self, &'static str> {
        if value.is_null() {
            return Err(UPDATE);
        }
        let size = value["size_bytes"].as_u64().ok_or(INVALID)?;
        if size > MAXIMUM as u64 {
            return Err("This YMinutes artifact exceeds 16 MiB. Use a shorter interval.");
        }
        let sha256 = value["sha256"].as_str().ok_or(INVALID)?;
        let mime = value["mime_type"].as_str().ok_or(INVALID)?;
        if size == 0
            || value["chunk_bytes"].as_u64() != Some(CHUNK as u64)
            || sha256.len() != 64
            || !sha256
                .bytes()
                .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
            || !matches!(
                (action, mime),
                ("frame", "image/png")
                    | (
                        "clip",
                        "audio/wav" | "audio/x-wav" | "audio/wave" | "audio/vnd.wave"
                    )
            )
        {
            return Err(INVALID);
        }
        Ok(Self {
            size: size as usize,
            sha256,
            mime,
        })
    }

    fn chunk(&self, response: &Value, uri: &str, offset: usize) -> Result<Vec<u8>, &'static str> {
        let [part] = response["contents"].as_array().ok_or(INVALID)?.as_slice() else {
            return Err(INVALID);
        };
        if offset >= self.size
            || !offset.is_multiple_of(CHUNK)
            || part["type"] != "blob"
            || part["mimeType"] != self.mime
            || part["uri"] != uri
            || part.get("text").is_some()
        {
            return Err(INVALID);
        }
        let blob = part["blob"].as_str().ok_or(INVALID)?;
        let length = (self.size - offset).min(CHUNK);
        if blob.len() != length.div_ceil(3) * 4 {
            return Err(INVALID);
        }
        let decoded = decode_block(blob).map_err(|_| INVALID)?;
        if decoded.len() != length || encode_block(&decoded) != blob {
            return Err(INVALID);
        }
        Ok(decoded)
    }
}

impl Minutes<'_> {
    pub async fn media(
        &self,
        database: &MeetingDatabase,
        meeting: &str,
        segment: &str,
        action: &str,
        preview_revision: Option<&str>,
    ) -> Result<Media, String> {
        let selection = database.media_evidence(meeting, segment).await?;
        let (record, moment) = &selection;
        let package = record["package"].as_str().ok_or(CHANGED)?;
        let revision = moment["revision"].as_u64().unwrap_or(1);
        if record["status"] != "stopped"
            || moment["state"] != "final"
            || preview_revision.is_some_and(|r| r != revision.to_string())
        {
            return Err(CHANGED.into());
        }
        let _permit = preview_revision
            .map(|_| {
                TRANSFERS
                    .try_acquire()
                    .ok_or("Another preview is in progress. Try again after it finishes.")
            })
            .transpose()?;
        let artifact = self.artifact(package, moment, action).await?;
        let recheck = || async {
            if database.media_evidence(meeting, segment).await? != selection {
                return Err(CHANGED.to_owned());
            }
            self.recheck_artifact(&artifact).await
        };
        let preview = if preview_revision.is_some() {
            let descriptor = Descriptor::parse(&artifact.descriptor, action)?;
            let mut data = Vec::with_capacity(descriptor.size);
            let mut digest = Context::new(&SHA256);
            for offset in (0..descriptor.size).step_by(CHUNK) {
                recheck().await?;
                let uri = format!(
                    "{}?v=1&offset={offset}&sha256={}",
                    artifact.handle, descriptor.sha256
                );
                let response = exec::timeout(
                    std::time::Duration::from_secs(15),
                    artifact.connection.read_resource(&uri, None),
                )
                .await
                .map_err(|_| "YMinutes media read timed out. Saved text is still available.")?
                .map_err(|_| CHANGED)?
                .ok_or(UPDATE)?;
                let chunk = descriptor.chunk(&response, &uri, offset)?;
                digest.update(&chunk);
                data.extend_from_slice(&chunk);
            }
            let sha256: String = digest
                .finish()
                .as_ref()
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect();
            if data.len() != descriptor.size || sha256 != descriptor.sha256 {
                return Err(INVALID.into());
            }
            Some(Preview {
                revision,
                mime: descriptor.mime.into(),
                sha256,
                data,
            })
        } else {
            None
        };
        recheck().await?;
        Ok(Media {
            handle: artifact.handle,
            preview,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn descriptors_are_bounded_and_bound_to_the_selected_media() {
        let mut descriptor = json!({"size_bytes":MAXIMUM,"chunk_bytes":CHUNK,"mime_type":"image/png","sha256":"a".repeat(64)});
        assert!(Descriptor::parse(&descriptor, "frame").is_ok());
        assert!(Descriptor::parse(&descriptor, "clip").is_err());
        assert_eq!(Descriptor::parse(&Value::Null, "frame").err(), Some(UPDATE));
        for (field, value) in [
            ("size_bytes", json!(0)),
            ("size_bytes", json!(MAXIMUM + 1)),
            ("size_bytes", json!(1.5)),
            ("chunk_bytes", json!(CHUNK - 1)),
            ("sha256", json!("A".repeat(64))),
            ("sha256", json!("a".repeat(63))),
            ("mime_type", json!("text/plain")),
        ] {
            let old = descriptor[field].take();
            descriptor[field] = value;
            assert!(Descriptor::parse(&descriptor, "frame").is_err());
            descriptor[field] = old;
        }
    }

    #[test]
    fn only_one_exact_blob_for_the_current_offset_is_accepted() {
        let descriptor = Descriptor {
            size: CHUNK + 1,
            sha256: "",
            mime: "audio/x-wav",
        };
        let part = json!({"uri":"selection","mimeType":"audio/x-wav","type":"blob","blob":"QQ=="});
        let response = json!({"contents":[part]});
        assert_eq!(
            descriptor.chunk(&response, "selection", CHUNK).unwrap(),
            b"A"
        );
        for offset in [0, 1, CHUNK - 1, CHUNK + 1, CHUNK * 2] {
            assert!(descriptor.chunk(&response, "selection", offset).is_err());
        }
        for invalid in [
            json!({"contents":[]}),
            json!({"contents":[part,part]}),
            json!({"contents":null}),
        ] {
            assert!(descriptor.chunk(&invalid, "selection", CHUNK).is_err());
        }
        for (key, value) in [
            ("uri", "elsewhere"),
            ("type", "text"),
            ("mimeType", "audio/wav"),
            ("text", "also"),
            ("blob", "QR=="),
            ("blob", "QQE="),
            ("blob", "!?=="),
        ] {
            let mut wrong = response.clone();
            wrong["contents"][0][key] = json!(value);
            assert!(descriptor.chunk(&wrong, "selection", CHUNK).is_err());
        }
    }
}
