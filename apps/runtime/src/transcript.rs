use std::{
    collections::{BTreeMap, HashMap, HashSet},
    sync::Arc,
};

use prost::Message as _;
use ycoding_core::{
    session::history::SessionSnapshot,
    ycoding_schema::{
        JsonObject, JsonValue, LosslessString, session_message::Info, stringify_json,
    },
};
use ycoding_protocol::{
    transcript::{message_segments, segment_revision},
    v5,
};

use crate::{convert, large};

/// Puts what a running reply has produced on its message, and gives the row a revision of its own.
pub(crate) fn add_replies(
    snapshot: &mut SessionSnapshot,
    replies: &BTreeMap<LosslessString, JsonObject>,
) {
    for (message, revision) in snapshot.messages.iter_mut().zip(&mut snapshot.revisions) {
        let Info::Assistant(assistant) = message.as_ref() else {
            continue;
        };
        let Some(live) = replies.get(assistant.id.as_lossless()) else {
            continue;
        };
        let live = JsonValue::Object(live.clone());
        *revision = segment_revision(format!("{revision}:{}", stringify_json(&live)).as_bytes());
        let mut assistant = assistant.clone();
        assistant
            .metadata
            .get_or_insert_with(Default::default)
            .insert("ycoding.live".into(), live);
        *message = Arc::new(Info::Assistant(assistant));
    }
}

/// Encoded bytes one page and one of its rows may take. A row never takes more than its page.
#[derive(Clone, Copy)]
pub(crate) struct Bounds {
    pub page: u64,
    pub row: u64,
}

impl Bounds {
    pub fn new(page: Option<u64>, row: Option<u64>) -> Self {
        let most = ycoding_protocol::limits::BULK_MESSAGE_BYTES;
        let page = page.unwrap_or(most).min(most);
        Self {
            page,
            row: row.unwrap_or(most).min(page),
        }
    }
}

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
        bounds: Bounds,
    ) -> Result<(v5::SnapshotTranscriptPage, Vec<v5::LosslessString>), &'static str> {
        let mut oversized = Vec::new();
        let mut rows = Vec::with_capacity(snapshot.messages.len());
        let mut segments = Vec::new();
        let mut sent = HashSet::new();
        let mut total = 0;
        for (original, revision) in snapshot.messages.iter().zip(&snapshot.revisions) {
            let id = original.id().as_lossless();
            let preview = if matches!(original.as_ref(), Info::Assistant(_)) {
                ":typed-assistant"
            } else {
                ""
            };
            let shortened =
                segment_revision(format!("{revision}:{}{preview}", bounds.row).as_bytes());
            let known = self.rows.get(id).filter(|(_, bytes)| *bytes <= bounds.row);
            let mut revision = revision.clone();
            let (references, encoded_bytes) = if let Some((_, bytes)) =
                known.filter(|(known, _)| *known == revision)
            {
                (None, *bytes)
            } else if let Some((_, bytes)) = known.filter(|(known, _)| *known == shortened) {
                revision = shortened;
                if large::readable(original) {
                    oversized.push(convert::wire(id));
                }
                (None, *bytes)
            } else {
                let (row, cut) = large::row(original, bounds.row).map_err(|error| error.0)?;
                let bytes = row.encode_to_vec();
                if cut {
                    revision = shortened;
                    if large::readable(original) {
                        oversized.push(convert::wire(id));
                    }
                }
                ycoding_protocol::validate_binary("ycoding.v5.Session_Message_Info", &bytes)
                    .map_err(|error| error.0)?;
                let encoded_bytes = bytes.len() as u64;
                if total + encoded_bytes > bounds.page {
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
            if total > bounds.page {
                return Err("byte limit");
            }
            rows.push(v5::SnapshotTranscriptRow {
                row: v5::SnapshotMessageRevision {
                    message_id: convert::wire(id),
                    revision,
                    encoded_bytes: Some(encoded_bytes),
                },
                references,
            });
        }
        Ok((v5::SnapshotTranscriptPage { rows, segments }, oversized))
    }
}
