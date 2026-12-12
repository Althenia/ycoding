use crate::{session::new_id, wire};
use serde_json::{Value, json};
use std::{io, io::Write, path::PathBuf};
use ycoding_client::{Client, Domain, Scope};

pub(crate) fn inline(
    text: &str,
    references: &[Value],
    files: &[crate::clipboard::File],
    mentions: &[Value],
) -> Option<Vec<Value>> {
    let units = text.encode_utf16().count()
        + references
            .iter()
            .map(|file| {
                file["uri"]
                    .as_str()
                    .unwrap_or_default()
                    .encode_utf16()
                    .count()
            })
            .sum::<usize>()
        + files
            .iter()
            .map(|file| 13 + file.mime.len() + 4 * file.bytes.len().div_ceil(3))
            .sum::<usize>();
    (units <= 24_000).then(|| {
        files.iter().zip(mentions).map(|(file, mention)| {
            json!({"uri":format!("data:{};base64,{}",file.mime,crate::terminal::base64(&file.bytes)),"name":file.name,"mention":mention})
        }).collect()
    })
}

pub(crate) fn list(messages: &[Value]) -> Vec<(String, String)> {
    messages
        .iter()
        .filter(|message| message["type"] == "user")
        .flat_map(|message| message["files"].as_array().into_iter().flatten())
        .filter_map(|file| {
            let digest = wire::field(&file["content"], "digest")?;
            Some((
                wire::field(file, "name").unwrap_or(digest).to_owned(),
                digest.to_owned(),
            ))
        })
        .collect()
}

fn asset(value: Domain, expected_digest: &str) -> io::Result<Vec<u8>> {
    let invalid = || io::Error::other("Invalid attachment response");
    let Domain::Object(fields) = value else {
        return Err(invalid());
    };
    let mut metadata = None;
    let mut bytes = None;
    for (key, value) in fields {
        match String::from_utf16(&key).ok().as_deref() {
            Some("metadata") => metadata = Some(wire::decode(value)?),
            Some("bytes") => {
                if let Domain::Bytes(value) = value {
                    bytes = Some(value);
                }
            }
            _ => {}
        }
    }
    let bytes = bytes.ok_or_else(invalid)?;
    if metadata.and_then(|value| value["data"]["bytes"].as_u64()) != Some(bytes.len() as u64) {
        return Err(invalid());
    }
    let digest: String = ring::digest::digest(&ring::digest::SHA256, &bytes)
        .as_ref()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    if digest != expected_digest {
        return Err(io::Error::other(
            "Attachment content does not match its identifier",
        ));
    }
    Ok(bytes)
}

pub(crate) async fn read(client: &Client, session: &str, digest: &str) -> io::Result<Vec<u8>> {
    let request = wire::encode(json!({"params":{"sessionID":session,"digest":digest}}));
    let value = compio::time::timeout(
        wire::READ_TIMEOUT,
        client.call(
            "session.attachment.read",
            Scope::Session(session.into()),
            request,
        ),
    )
    .await
    .map_err(|_| io::Error::other("Attachment read timed out"))?
    .map_err(|error| io::Error::other(error.to_string()))?;
    asset(value, digest)
}

pub(crate) fn save(bytes: &[u8]) -> io::Result<PathBuf> {
    let path = std::env::temp_dir().join(format!("ycoding-{}", new_id("attachment")?));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&path)?;
    if let Err(error) = file.write_all(bytes) {
        drop(file);
        let _ = std::fs::remove_file(&path);
        return Err(error);
    }
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn attachment_asset_checks_length_and_requested_digest() {
        let response = |size, bytes| {
            Domain::Object(vec![
                (
                    "metadata".encode_utf16().collect(),
                    wire::encode(json!({"data":{"mime":"image/png","bytes":size}})),
                ),
                ("bytes".encode_utf16().collect(), Domain::Bytes(bytes)),
            ])
        };
        let digest = "039058c6f2c0cb492c533b0a4d14ef77cc0f78abccced5287d84a1a2011cfb81";
        assert_eq!(
            asset(response(3, vec![1, 2, 3]), digest).unwrap(),
            vec![1, 2, 3]
        );
        assert!(asset(response(4, vec![1, 2, 3]), digest).is_err());
        assert!(asset(response(3, vec![1, 2, 4]), digest).is_err());
    }

    #[test]
    fn exported_attachment_is_private_and_contains_exact_bytes() {
        let path = save(&[0, 1, 2, 255]).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), vec![0, 1, 2, 255]);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        std::fs::remove_file(path).unwrap();
    }
}
