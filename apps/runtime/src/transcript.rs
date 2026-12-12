use std::collections::{HashMap, HashSet};

use prost::Message as _;
use ycoding_core::{session::history::SessionSnapshot, ycoding_schema::LosslessString};
use ycoding_protocol::{
    transcript::{message_segments, segment_revision},
    v5,
};

use crate::{convert, message};

pub(crate) struct Conditional<'a> {
    rows: HashMap<LosslessString, (&'a str, u64)>,
    segments: HashSet<&'a str>,
}

impl<'a> Conditional<'a> {
    pub fn new(known: &'a v5::SnapshotTranscriptKnown, source_epoch: &str) -> Self {
        let same_source = known
            .source_epoch
            .as_ref()
            .and_then(|value| convert::domain(value).ok())
            .is_some_and(|value| value.as_str() == Some(source_epoch));
        if !same_source {
            return Self {
                rows: HashMap::new(),
                segments: HashSet::new(),
            };
        }
        Self {
            rows: known
                .rows
                .iter()
                .filter_map(|row| {
                    Some((
                        convert::domain(&row.message_id).ok()?,
                        (row.revision.as_str(), row.encoded_bytes?),
                    ))
                })
                .collect(),
            segments: known.segments.iter().map(String::as_str).collect(),
        }
    }

    pub fn page(
        &self,
        snapshot: &SessionSnapshot,
    ) -> Result<v5::SnapshotTranscriptPage, &'static str> {
        let mut rows = Vec::with_capacity(snapshot.messages.len());
        let mut segments = Vec::new();
        let mut sent = HashSet::new();
        let mut total = 0;
        for (original, revision) in snapshot.messages.iter().zip(&snapshot.revisions) {
            let id = original.id().as_lossless();
            let (references, encoded_bytes) = if let Some((_, bytes)) =
                self.rows.get(id).filter(|(known, _)| *known == revision)
            {
                (None, *bytes)
            } else {
                let bytes = message::message(original)
                    .map_err(|error| error.0)?
                    .encode_to_vec();
                ycoding_protocol::validate_binary("ycoding.v5.Session_Message_Info", &bytes)
                    .map_err(|error| error.0)?;
                let encoded_bytes = bytes.len() as u64;
                if total + encoded_bytes > ycoding_protocol::limits::BULK_MESSAGE_BYTES {
                    return Err("byte limit");
                }
                let items = message_segments(&bytes)
                    .into_iter()
                    .map(|part| {
                        let digest = segment_revision(part);
                        if !self.segments.contains(digest.as_str()) && sent.insert(digest.clone()) {
                            segments.push(v5::SnapshotTranscriptSegment {
                                revision: digest.clone(),
                                data: part.to_vec(),
                            });
                        }
                        digest
                    })
                    .collect();
                (
                    Some(v5::SnapshotTranscriptReferences { items }),
                    encoded_bytes,
                )
            };
            total += encoded_bytes;
            if total > ycoding_protocol::limits::BULK_MESSAGE_BYTES {
                return Err("byte limit");
            }
            rows.push(v5::SnapshotTranscriptRow {
                row: v5::SnapshotMessageRevision {
                    message_id: convert::wire(id),
                    revision: revision.clone(),
                    encoded_bytes: Some(encoded_bytes),
                },
                references,
            });
        }
        Ok(v5::SnapshotTranscriptPage { rows, segments })
    }
}
