use super::{Next, PAGE_BYTES, SEARCH_BYTES, budget::Continuation, invalid_cursor, provenance};
use crate::session::readable::{self, Part};
use icu_segmenter::GraphemeClusterSegmenter;
use std::ops::Range;
use ycoding_schema::{
    JsonValue, LosslessString, ObjectEncoder, session, session_message, stringify_json,
};
use ycoding_store::Error;

#[derive(Clone, Default)]
pub(super) struct Answer {
    pub(super) before: Option<LosslessString>,
    pub(super) continuation: Option<Continuation>,
    hit: Option<Hit>,
}

#[derive(Clone)]
struct Hit {
    message: session_message::Id,
    role: &'static str,
    created: i64,
    found: Option<u64>,
    range: Range<u64>,
    total: u64,
}

#[derive(Clone, Copy)]
pub(super) struct Limit {
    pub(super) envelope: usize,
    pub(super) compact: usize,
}

impl Limit {
    pub(super) fn measure(self, value: &JsonValue) -> Result<usize, Error> {
        let body = stringify_json(value);
        let length = body.len();
        if length > self.compact {
            return Err(too_large());
        }
        let quoted = stringify_json(&JsonValue::String(body.into()));
        let bytes = length
            + quoted.len()
            + r#"{"isError":false,"structuredContent":,"content":[{"type":"text","text":}]}"#.len();
        (bytes <= self.envelope)
            .then_some(bytes)
            .ok_or_else(too_large)
    }
}

pub(super) fn stop(id: &session::Id, explain: bool) -> JsonValue {
    ObjectEncoder::new()
        .field("action", "history")
        .field("sessionID", id)
        .field("stop", "budget")
        .optional(
            "reason",
            &explain.then(|| {
                LosslessString::from(
                    "History allowance reached. Use the evidence already returned.",
                )
            }),
        )
        .finish()
}

pub(super) fn too_large() -> Error {
    Error::Domain {
        kind: "history_size",
        message: "The exact match, grapheme or provenance cannot fit this history page. Use a shorter phrase or a targeted message ID.",
    }
}

impl Answer {
    pub(super) fn unfinished(id: &session::Id, seq: i64) -> Self {
        Self {
            before: Some(super::encode_cursor(id, seq).into()),
            continuation: None,
            hit: None,
        }
    }

    pub(super) fn heap_bytes(&self) -> usize {
        self.before.as_ref().map_or(0, LosslessString::heap_bytes)
            + self
                .hit
                .as_ref()
                .map_or(0, |hit| hit.message.as_lossless().heap_bytes())
    }

    pub(super) fn range(&self, id: &session_message::Id) -> Option<Range<u64>> {
        self.hit
            .as_ref()
            .filter(|hit| &hit.message == id)
            .map(|hit| hit.range.clone())
    }

    pub(super) fn detail(&self, id: &session_message::Id, offset: u64) -> Option<Self> {
        let hit = self.hit.as_ref()?;
        (&hit.message == id && hit.range.start == offset && !hit.range.is_empty()).then(|| Self {
            before: None,
            continuation: self.continuation,
            hit: Some(Hit {
                found: None,
                ..hit.clone()
            }),
        })
    }

    pub(super) fn next_range(&self) -> Option<(&session_message::Id, u64)> {
        let hit = self.hit.as_ref()?;
        (!hit.range.is_empty() && hit.range.end < hit.total)
            .then_some((&hit.message, hit.range.end))
    }

    pub(super) fn next(&self) -> Next {
        match &self.hit {
            Some(_) if self.next_range().is_some() => Next::MissingRange,
            Some(hit) if !hit.range.is_empty() => Next::UseEvidence,
            None if self.before.is_some() => Next::ContinueSearch,
            _ => Next::Stop,
        }
    }

    pub(super) fn value(&self, id: &session::Id, reused: bool, text: Option<&str>) -> JsonValue {
        let mut output = ObjectEncoder::new()
            .field("action", "history")
            .field("sessionID", id)
            .field("lookup", if reused { "reused" } else { "scan" })
            .field("found", &self.hit.is_some())
            .optional("before", &self.before)
            .optional(
                "continuation",
                &self
                    .continuation
                    .map(|value| LosslessString::from(value.as_str())),
            );
        if let Some(hit) = &self.hit {
            output = output
                .field("messageID", &hit.message)
                .field("role", hit.role)
                .field("created", &(hit.created as f64))
                .optional("match", &hit.found.map(|at| at as f64))
                .field("offset", &(hit.range.start as f64))
                .optional(
                    "next",
                    &(hit.range.end < hit.total).then_some(hit.range.end as f64),
                )
                .field("total", &(hit.total as f64));
            if let Some(text) = text {
                output = output.field("text", text);
            } else if !reused {
                output = output.field("covered", &true);
            }
        }
        output.finish()
    }
}

pub(super) fn fit(
    id: &session::Id,
    covered: Vec<Range<u64>>,
    message: &session_message::Info,
    offset: u64,
    found: Option<(u64, u64)>,
    limit: Limit,
    next_continuation: Option<Continuation>,
) -> Result<(Answer, JsonValue), Error> {
    let (role, created) = provenance(message)?;
    let (start, end) = found.unwrap_or((offset, offset));
    let from = start.saturating_sub(SEARCH_BYTES as u64);
    let mut window = Part::for_model(from, start - from + PAGE_BYTES as u64 + 4);
    readable::read(message, &mut window);
    if start > window.total || (start == window.total && start != 0) {
        return Err(invalid_cursor());
    }
    let base = window.offset();
    let mut edges = GraphemeClusterSegmenter::new()
        .segment_str(&window.text)
        .collect::<Vec<_>>();
    if window.next().is_some() {
        edges.pop();
    }
    let first = edges
        .partition_point(|&at| base + at as u64 <= start)
        .checked_sub(1)
        .ok_or_else(too_large)?;
    if base > 0 && first == 0 {
        return Err(too_large());
    }
    if found.is_none() && base + edges[first] as u64 != offset {
        return Err(invalid_cursor());
    }
    let last = if found.is_some() {
        edges.partition_point(|&at| base + (at as u64) < end)
    } else {
        first + usize::from(start < window.total)
    };
    let required =
        base + edges[first] as u64..base + *edges.get(last).ok_or_else(too_large)? as u64;
    let hit = Hit {
        message: message.id().clone(),
        role,
        created,
        found: found.map(|span| span.0),
        range: required.clone(),
        total: window.total,
    };
    let before = found.map(|_| message.id().as_lossless().clone());
    let mut left = if found.is_some() {
        required.start.saturating_sub(256)
    } else {
        start
    };
    let mut right = window.total;
    for range in covered {
        if range.start <= required.start && range.end >= required.end {
            let answer = Answer {
                before,
                continuation: (range.end < window.total)
                    .then_some(next_continuation)
                    .flatten(),
                hit: Some(Hit {
                    range: required.start..range.end,
                    ..hit
                }),
            };
            let value = answer.value(id, false, None);
            return Ok((answer, value));
        }
        if range.end <= required.start {
            left = left.max(range.end);
        }
        if range.start >= required.end {
            right = right.min(range.start);
        }
    }
    let candidate = |radius: u64| {
        let from = required.start.saturating_sub(radius).max(left);
        let until = required.end.saturating_add(radius).min(right);
        let low = edges.partition_point(|&at| base + (at as u64) < from);
        let high = edges.partition_point(|&at| base + at as u64 <= until) - 1;
        let range = edges[low]..edges[high];
        let absolute = base + range.start as u64..base + range.end as u64;
        let continuation = (absolute.end < window.total)
            .then_some(next_continuation)
            .flatten();
        let answer = Answer {
            before: before.clone(),
            continuation,
            hit: Some(Hit {
                range: absolute,
                ..hit.clone()
            }),
        };
        let value = answer.value(id, false, Some(&window.text[range]));
        limit.measure(&value).ok().map(|_| (answer, value))
    };
    let mut best = candidate(0).ok_or_else(too_large)?;
    let mut low = 0;
    let mut high = limit.envelope.min(limit.compact) as u64 + 1;
    while high - low > 1 {
        let middle = low + (high - low) / 2;
        if let Some(value) = candidate(middle) {
            best = value;
            low = middle;
        } else {
            high = middle;
        }
    }
    Ok(best)
}
