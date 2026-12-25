use super::{
    Delivery, Error, Handle, PresentationChange, Presentations, UsagePresentation, UsageStageFence,
    facts,
};
use crate::Snapshot;
use std::{
    collections::BTreeMap,
    io::Write as _,
    path::{Path, PathBuf},
    sync::{Arc, PoisonError},
};
use ycoding_schema::{
    DomainDecode, DomainEncode, JsonPath, JsonValue, LosslessString, ObjectDecoder, ObjectEncoder,
    parse_json, stringify_json,
};

const VERSION: &str = "1";
const BYTES: u64 = 32 * 1024 * 1024;

pub(super) type Written = (LosslessString, usize, u64, u64);

pub(super) struct Retained {
    privacy: u64,
    withdrawn: u64,
    revocation: u64,
    held: bool,
    revision: LosslessString,
    entries: BTreeMap<String, Arc<UsagePresentation>>,
}

impl Retained {
    pub(super) fn revision(&self) -> &LosslessString {
        &self.revision
    }

    pub(super) fn get(&self, key: &str) -> Option<Arc<UsagePresentation>> {
        self.entries.get(key).cloned()
    }
}

pub(super) fn upgraded(root: &Path) -> bool {
    let marker = path_for(root);
    if root.exists() {
        return !marker.exists();
    }
    if let Err(error) = std::fs::write(marker, []) {
        tracing::warn!("Usage retention marker could not be written ({error})");
    }
    false
}

fn path_for(root: &Path) -> PathBuf {
    let mut path = root.to_path_buf().into_os_string();
    path.push(".retained.json");
    path.into()
}

impl Handle {
    pub(super) fn readable_retained<'a>(
        &self,
        state: &'a Presentations,
        snapshot: &Snapshot,
    ) -> Option<&'a Retained> {
        let retained = state.retained.as_ref().filter(|retained| !retained.held)?;
        if self.0.store.is_fenced()
            || self.0.store.analytics_revocation() != retained.revocation
            || snapshot
                .analytics_revocation()
                .is_some_and(|seen| seen != retained.revocation)
        {
            return None;
        }
        let delivery = UsageStageFence::capture_delivery(snapshot, &self.0.store)
            .ok()
            .flatten()?;
        (delivery.privacy == retained.privacy
            && facts::withdrawn(snapshot).ok()? == retained.withdrawn)
            .then_some(retained)
    }

    pub fn has_retained(&self, snapshot: &Snapshot) -> Result<bool, Error> {
        let state = self
            .0
            .presentations
            .lock()
            .map_err(|_| Error::Unavailable)?;
        Ok(self.readable_retained(&state, snapshot).is_some())
    }

    pub fn usage_rebuild(&self) -> Result<Option<bool>, Error> {
        let snapshot = self.0.store.snapshot()?;
        let state = self
            .0
            .presentations
            .lock()
            .map_err(|_| Error::Unavailable)?;
        Ok(match &state.publication {
            Some(publication) if publication.unrevoked(&snapshot, &self.0.store) => None,
            Some(_) => Some(false),
            None => Some(state.upgraded),
        })
    }

    pub fn keep_prices(&self, prices: JsonValue) -> Result<(), Error> {
        self.0
            .presentations
            .lock()
            .map_err(|_| Error::Unavailable)?
            .prices = Some(prices);
        Ok(())
    }

    pub fn retain_presentations(&self) -> Result<(), Error> {
        let path = path_for(&self.0.root);
        let writer = self
            .0
            .presentations
            .lock()
            .map_err(|_| Error::Unavailable)?
            .writer
            .clone();
        let mut written = writer.lock().unwrap_or_else(PoisonError::into_inner);
        let snapshot = self.0.store.snapshot()?;
        let Some(delivery) = UsageStageFence::capture_delivery(&snapshot, &self.0.store)? else {
            return Ok(());
        };
        let withdrawn = facts::withdrawn(&snapshot)?;
        let (prices, revision, entries) = {
            let state = self
                .0
                .presentations
                .lock()
                .map_err(|_| Error::Unavailable)?;
            let Some(prices) = state.prices.clone() else {
                return Ok(());
            };
            if state.closed || (!state.pending.is_empty() && path.exists()) {
                return Ok(());
            }
            let kept = state.retained.as_ref().filter(|retained| {
                retained.privacy == delivery.privacy
                    && retained.withdrawn == withdrawn
                    && retained.revocation == self.0.store.analytics_revocation()
            });
            let mut entries = kept
                .map(|retained| retained.entries.clone())
                .unwrap_or_default();
            let mut revision = kept.map(|retained| retained.revision.clone());
            if let Some(publication) = state
                .publication
                .as_ref()
                .filter(|value| value.unrevoked(&snapshot, &self.0.store))
            {
                for (key, entry) in &state.ready {
                    if let Some(value) = entry
                        .value
                        .as_ref()
                        .or(entry.last_good.as_ref())
                        .filter(|value| publication.verified(value))
                    {
                        revision = Some(publication.revision.clone());
                        entries.insert(key.clone(), value.clone());
                    }
                }
            }
            let Some(revision) = revision.filter(|_| !entries.is_empty()) else {
                return Ok(());
            };
            (prices, revision, entries)
        };
        let signature = (revision.clone(), entries.len(), delivery.privacy, withdrawn);
        if written.as_ref() == Some(&signature) && path.exists() {
            return Ok(());
        }
        let body = encode(
            &self.0.store,
            &delivery,
            withdrawn,
            &revision,
            prices,
            &entries,
        );
        let bytes = format!("{}\n{body}", checksum(&body));
        if bytes.len() as u64 > BYTES {
            return Err(Error::Limit);
        }
        let partial = path.with_extension("partial");
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let mut file = options.open(&partial)?;
        file.write_all(bytes.as_bytes())?;
        file.sync_all()?;
        std::fs::rename(partial, &path)?;
        #[cfg(unix)]
        if let Some(parent) = path.parent() {
            std::fs::File::open(parent)?.sync_all()?;
        }
        *written = Some(signature);
        Ok(())
    }

    pub fn restore_presentations(&self) -> Result<Option<JsonValue>, Error> {
        let path = path_for(&self.0.root);
        match std::fs::metadata(&path) {
            Ok(metadata) if metadata.len() <= BYTES => {}
            Ok(_) => return Ok(None),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        }
        let stored = String::from_utf8(std::fs::read(&path)?).ok();
        let Some(body) = stored
            .as_deref()
            .and_then(|stored| stored.split_once('\n'))
            .filter(|(expected, body)| *expected == checksum(body))
            .map(|(_, body)| body)
        else {
            return Ok(None);
        };
        let revocation = self.0.store.analytics_revocation();
        let snapshot = self.0.store.snapshot()?;
        let Some(delivery) = UsageStageFence::capture_delivery(&snapshot, &self.0.store)? else {
            return Ok(None);
        };
        let Some((prices, retained)) = decode(
            &self.0.store,
            &delivery,
            facts::withdrawn(&snapshot)?,
            revocation,
            body,
        ) else {
            return Ok(None);
        };
        let mut state = self
            .0
            .presentations
            .lock()
            .map_err(|_| Error::Unavailable)?;
        if state.publication.is_none() {
            state.retained = Some(retained);
        }
        Ok(Some(prices))
    }

    pub fn retained_held(&self) -> Result<bool, Error> {
        Ok(self
            .0
            .presentations
            .lock()
            .map_err(|_| Error::Unavailable)?
            .retained
            .as_ref()
            .is_some_and(|retained| retained.held))
    }

    pub fn release_retained(&self) -> Result<(), Error> {
        if let Some(retained) = &mut self
            .0
            .presentations
            .lock()
            .map_err(|_| Error::Unavailable)?
            .retained
        {
            retained.held = false;
        }
        Ok(())
    }

    pub fn forget_retained(&self) -> Result<(), Error> {
        self.0
            .presentations
            .lock()
            .map_err(|_| Error::Unavailable)?
            .retained = None;
        Ok(())
    }

    pub fn hold_retained(&self) -> Result<(), Error> {
        let observers = {
            let mut state = self
                .0
                .presentations
                .lock()
                .map_err(|_| Error::Unavailable)?;
            let Some(retained) = &mut state.retained else {
                return Ok(());
            };
            retained.held = true;
            state.observers.values().cloned().collect::<Vec<_>>()
        };
        for observer in observers {
            observer(PresentationChange::Queued);
        }
        Ok(())
    }
}

fn identity(store: &crate::Client) -> String {
    store
        .metadata()
        .database_identity
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn checksum(body: &str) -> String {
    let mut hash = crate::digest::Digest::new();
    hash.update(body.as_bytes());
    hash.finish()
}

fn text(value: &str) -> JsonValue {
    JsonValue::String(value.into())
}

fn encode(
    store: &crate::Client,
    delivery: &Delivery,
    withdrawn: u64,
    revision: &LosslessString,
    prices: JsonValue,
    entries: &BTreeMap<String, Arc<UsagePresentation>>,
) -> String {
    let entries = entries
        .iter()
        .map(|(key, value)| {
            let refs = value
                .price_refs
                .iter()
                .map(|(directory, workspace, provider, model, profile)| {
                    let optional = |value: &Option<LosslessString>| {
                        value.as_ref().map_or(JsonValue::Null, DomainEncode::encode)
                    };
                    JsonValue::Array(vec![
                        directory.encode(),
                        optional(workspace),
                        provider.encode(),
                        model.encode(),
                        optional(profile),
                    ])
                })
                .collect();
            ObjectEncoder::new()
                .field("key", &text(key))
                .field(
                    "summary",
                    &value
                        .summary
                        .as_ref()
                        .map_or(JsonValue::Null, DomainEncode::encode),
                )
                .field(
                    "reports",
                    &JsonValue::Array(value.reports.iter().map(DomainEncode::encode).collect()),
                )
                .field("asOf", &value.as_of)
                .field("priceRefs", &JsonValue::Array(refs))
                .finish()
        })
        .collect();
    stringify_json(
        &ObjectEncoder::new()
            .field("version", &text(VERSION))
            .field("identity", &text(&identity(store)))
            .field("generation", &text(&delivery.source_generation.to_string()))
            .field("privacy", &text(&delivery.privacy.to_string()))
            .field("withdrawn", &text(&withdrawn.to_string()))
            .field("revision", revision)
            .field("prices", &prices)
            .field("entries", &JsonValue::Array(entries))
            .finish(),
    )
}

fn decode(
    store: &crate::Client,
    delivery: &Delivery,
    withdrawn: u64,
    revocation: u64,
    source: &str,
) -> Option<(JsonValue, Retained)> {
    let value = parse_json(source).ok()?;
    let path = JsonPath::default();
    let object = ObjectDecoder::new(&value, &path).ok()?;
    object.literal("version", &text(VERSION)).ok()?;
    object.literal("identity", &text(&identity(store))).ok()?;
    object
        .literal("generation", &text(&delivery.source_generation.to_string()))
        .ok()?;
    object
        .literal("privacy", &text(&delivery.privacy.to_string()))
        .ok()?;
    object
        .literal("withdrawn", &text(&withdrawn.to_string()))
        .ok()?;
    let revision: LosslessString = object.field("revision").ok()?;
    let JsonValue::Array(rows) = object.field::<JsonValue>("entries").ok()? else {
        return None;
    };
    let mut entries = BTreeMap::new();
    for row in &rows {
        let (key, presentation) = entry(row, &revision)?;
        entries.insert(key, Arc::new(presentation));
    }
    Some((
        object.field("prices").ok()?,
        Retained {
            privacy: delivery.privacy,
            withdrawn,
            revocation,
            held: true,
            revision,
            entries,
        },
    ))
}

fn entry(row: &JsonValue, revision: &LosslessString) -> Option<(String, UsagePresentation)> {
    let path = JsonPath::default();
    let object = ObjectDecoder::new(row, &path).ok()?;
    let key = object.field::<LosslessString>("key").ok()?;
    let summary: Option<ycoding_schema::provider_request::Summary> =
        match object.field::<JsonValue>("summary").ok()? {
            JsonValue::Null => None,
            value => Some(DomainDecode::decode(&value).ok()?),
        };
    let JsonValue::Array(reports) = object.field::<JsonValue>("reports").ok()? else {
        return None;
    };
    let JsonValue::Array(refs) = object.field::<JsonValue>("priceRefs").ok()? else {
        return None;
    };
    let price_refs = refs
        .iter()
        .map(|value| {
            let JsonValue::Array(parts) = value else {
                return None;
            };
            let [directory, workspace, provider, model, profile] = parts.as_slice() else {
                return None;
            };
            let required = |value: &JsonValue| LosslessString::decode(value).ok();
            let optional = |value: &JsonValue| match value {
                JsonValue::Null => Some(None),
                value => required(value).map(Some),
            };
            Some((
                required(directory)?,
                optional(workspace)?,
                required(provider)?,
                required(model)?,
                optional(profile)?,
            ))
        })
        .collect::<Option<Vec<_>>>()?;
    Some((
        key.as_str()?.to_owned(),
        UsagePresentation {
            summary,
            reports: reports
                .iter()
                .map(|value| DomainDecode::decode(value).ok())
                .collect::<Option<Vec<_>>>()?,
            revision: revision.clone(),
            as_of: object.field("asOf").ok()?,
            price_refs,
        },
    ))
}
