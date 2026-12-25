use std::ops::Bound;
use ycoding_store::{Error, IndexCursor, IndexOrder, IndexQuery, Snapshot, TableSpec};

pub const UNREADABLE: &str = "a stored record cannot be read";
pub const UNUSABLE: &str = "a stored item cannot be used";
pub const UNSAVED: &str = "an item cannot be saved";
const PAGE: usize = 128;

pub struct Page<R, C> {
    pub records: Vec<R>,
    pub next: Option<C>,
    pub skipped: usize,
}

pub fn report(stage: &'static str, item: &str, reason: &'static str) {
    tracing::warn!(
        stage,
        session = session(item),
        item,
        reason,
        "stored item skipped; it is kept unchanged"
    );
}

fn session(item: &str) -> &str {
    item.find("ses_").map_or("unknown", |start| {
        item[start..].split('/').next().unwrap_or("unknown")
    })
}

pub fn item(key: &[u8]) -> String {
    let mut parts = vec![String::new()];
    let mut bytes = key.iter().copied().peekable();
    while let Some(byte) = bytes.next() {
        if byte == 0 && bytes.peek() == Some(&0) {
            bytes.next();
            parts.push(String::new());
        } else if (byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
            && let Some(part) = parts.last_mut()
        {
            part.push(char::from(byte));
        }
    }
    parts.retain(|part| !part.is_empty());
    parts.join("/").chars().take(160).collect()
}

fn walked(prefix: Option<&[u8]>, key: &[u8]) -> String {
    match prefix {
        Some(prefix) => format!("{}/{}", item(prefix), item(key)),
        None => item(key),
    }
}

pub fn page<T: TableSpec>(
    snapshot: &Snapshot,
    after: Option<&[u8]>,
    limit: usize,
    stage: &'static str,
) -> Result<Page<T::Record, Vec<u8>>, Error> {
    let entries = snapshot.scan_each::<T>(
        after.map_or(Bound::Unbounded, Bound::Excluded),
        Bound::Unbounded,
        limit,
    )?;
    let next = (entries.len() == limit)
        .then(|| entries.last().map(|(key, _)| key.clone()))
        .flatten();
    let read = entries.len();
    let records = entries
        .into_iter()
        .filter_map(|(key, record)| {
            record
                .inspect_err(|_| report(stage, &item(&key), UNREADABLE))
                .ok()
        })
        .collect::<Vec<_>>();
    Ok(Page {
        skipped: read - records.len(),
        records,
        next,
    })
}

pub fn all<T: TableSpec>(
    snapshot: &Snapshot,
    stage: &'static str,
) -> Result<Vec<T::Record>, Error> {
    let mut records = Vec::new();
    let mut after = None;
    loop {
        let mut page = page::<T>(snapshot, after.as_deref(), PAGE, stage)?;
        records.append(&mut page.records);
        let Some(next) = page.next else {
            return Ok(records);
        };
        after = Some(next);
    }
}

pub fn primary_all<T: TableSpec>(
    snapshot: &Snapshot,
    prefix: &[u8],
    stage: &'static str,
) -> Result<Vec<T::Record>, Error> {
    let mut end = prefix.to_vec();
    end.push(u8::MAX);
    let mut records = Vec::new();
    let mut after: Option<Vec<u8>> = None;
    loop {
        let entries = snapshot.scan_each::<T>(
            after
                .as_deref()
                .map_or(Bound::Included(prefix), Bound::Excluded),
            Bound::Excluded(&end),
            PAGE,
        )?;
        let done = entries.len() < PAGE;
        after = entries.last().map(|(key, _)| key.clone());
        records.extend(entries.into_iter().filter_map(|(key, record)| {
            record
                .inspect_err(|_| report(stage, &item(&key), UNREADABLE))
                .ok()
        }));
        if done {
            return Ok(records);
        }
    }
}

pub fn index_page<T: TableSpec>(
    snapshot: &Snapshot,
    name: &str,
    query: IndexQuery<'_>,
    stage: &'static str,
) -> Result<Page<T::Record, IndexCursor>, Error> {
    let limit = query.limit;
    let prefix = query.prefix;
    let entries = snapshot.index_range_each::<T>(name, query)?;
    let next = (entries.len() == limit)
        .then(|| entries.last().map(|(cursor, _)| cursor.clone()))
        .flatten();
    let read = entries.len();
    let records = entries
        .into_iter()
        .filter_map(|(cursor, record)| {
            record
                .inspect_err(|_| report(stage, &walked(prefix, &cursor.primary_key), UNREADABLE))
                .ok()
        })
        .collect::<Vec<_>>();
    Ok(Page {
        skipped: read - records.len(),
        records,
        next,
    })
}

pub fn index_all<T: TableSpec>(
    snapshot: &Snapshot,
    name: &str,
    prefix: &[u8],
    stage: &'static str,
) -> Result<Vec<T::Record>, Error> {
    let mut records = Vec::new();
    let mut after = None;
    loop {
        let mut page = index_page::<T>(
            snapshot,
            name,
            IndexQuery {
                lower: Bound::Unbounded,
                upper: Bound::Unbounded,
                prefix: Some(prefix),
                order: IndexOrder::Ascending,
                after: after.as_ref(),
                limit: PAGE,
            },
            stage,
        )?;
        records.append(&mut page.records);
        let Some(next) = page.next else {
            return Ok(records);
        };
        after = Some(next);
    }
}

pub fn usable<V>(
    result: Result<V, Error>,
    stage: &'static str,
    item: &str,
    reason: &'static str,
) -> Result<Option<V>, Error> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(error) if !error.stops_start() => {
            report(stage, item, reason);
            Ok(None)
        }
        Err(error) => Err(error),
    }
}

pub fn get<T: TableSpec>(
    snapshot: &Snapshot,
    key: &[u8],
    stage: &'static str,
) -> Result<Option<T::Record>, Error> {
    usable(snapshot.get::<T>(key), stage, &item(key), UNREADABLE).map(Option::flatten)
}
