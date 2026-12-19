use std::{collections::BTreeMap, path::PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value as Json};
use ycoding_client::atelier::{
    eval::{self, State},
    spec::{Spec, Value},
};

use super::{
    bridge,
    state::{Live, Origin, SAVED_LIMIT, Saved, fresh_id},
};

const VERSION: u32 = 1;
const SCHEMA: u32 = 2;
const FILE_MAX_BYTES: u64 = 1_048_576;
const MAX_RECORDS: usize = 256;

#[derive(Default, Serialize, Deserialize)]
struct File {
    version: u32,
    records: BTreeMap<String, Record>,
}

#[derive(Serialize, Deserialize)]
struct Record {
    schema: u32,
    revision: u32,
    values: BTreeMap<String, Stored>,
    touched: Vec<String>,
    saved: Vec<Scenario>,
    stamp: u64,
}

#[derive(Clone, Serialize, Deserialize)]
struct Scenario {
    #[serde(default)]
    id: String,
    number: usize,
    revision: u32,
    values: BTreeMap<String, Stored>,
    #[serde(default)]
    summary: String,
    #[serde(flatten)]
    scene: Map<String, Json>,
    #[serde(default)]
    origin: StoredOrigin,
    #[serde(default)]
    from: Option<usize>,
}

#[derive(Clone, Copy, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum StoredOrigin {
    #[default]
    Save,
    Fork,
    Restore,
}

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(untagged)]
enum Stored {
    Number(f64),
    Bool(bool),
}

fn stored(values: &State) -> BTreeMap<String, Stored> {
    values
        .iter()
        .map(|(id, value)| {
            let value = match *value {
                Value::Number(number) => Stored::Number(number),
                Value::Bool(flag) => Stored::Bool(flag),
            };
            (id.clone(), value)
        })
        .collect()
}

fn loaded(values: &BTreeMap<String, Stored>) -> State {
    values
        .iter()
        .map(|(id, value)| {
            let value = match *value {
                Stored::Number(number) => Value::Number(number),
                Stored::Bool(flag) => Value::Bool(flag),
            };
            (id.clone(), value)
        })
        .collect()
}

pub(crate) struct Disk {
    path: PathBuf,
    file: File,
    remote: bool,
}

impl Disk {
    pub(crate) fn open(path: PathBuf) -> Self {
        let file = crate::preferences::read_with_limit(&path, FILE_MAX_BYTES)
            .ok()
            .flatten()
            .and_then(|bytes| serde_json::from_slice::<File>(&bytes).ok())
            .filter(|file| file.version == VERSION)
            .unwrap_or_default();
        Self {
            path,
            file,
            remote: false,
        }
    }

    pub(crate) fn serve_remote(&mut self) {
        self.remote = true;
    }

    pub(crate) fn restore(&self, key: &str, live: &mut Live, spec: &Spec) {
        let Some(record) = self
            .file
            .records
            .get(key)
            .filter(|record| record.schema == SCHEMA)
        else {
            return;
        };
        let skipped = record.saved.len().saturating_sub(SAVED_LIMIT);
        if !self.remote {
            live.saved = record
                .saved
                .iter()
                .skip(skipped)
                .filter_map(|scenario| {
                    let scene = bridge::decode_scene(&scenario.scene)?;
                    let values = loaded(&scenario.values);
                    let summary = match scenario.summary.as_str() {
                        "" if scenario.revision == live.revision => {
                            crate::atelier::result_summary(spec, &values)
                        }
                        "" => format!("result from revision {} not recorded", scenario.revision),
                        summary => summary.to_owned(),
                    };
                    Some(Saved {
                        id: match scenario.id.as_str() {
                            "" => fresh_id(),
                            id => id.to_owned(),
                        },
                        number: scenario.number,
                        revision: scenario.revision,
                        values,
                        summary,
                        scene,
                        origin: match scenario.origin {
                            StoredOrigin::Save => Origin::Save,
                            StoredOrigin::Fork => Origin::Fork,
                            StoredOrigin::Restore => Origin::Restore,
                        },
                        from: scenario.from,
                    })
                })
                .collect();
        }
        if record.revision != live.revision {
            return;
        }
        for (id, value) in loaded(&record.values) {
            if live.values.contains_key(&id) && eval::set(spec, &live.values, &id, value).is_ok() {
                live.values.insert(id, value);
            }
        }
        live.touched = record
            .touched
            .iter()
            .filter(|id| live.values.contains_key(*id))
            .cloned()
            .collect();
    }

    pub(crate) fn record(&mut self, key: &str, live: &Live) {
        let saved: Vec<Scenario> = if self.remote {
            self.file
                .records
                .get(key)
                .map(|record| record.saved.clone())
                .unwrap_or_default()
        } else {
            live.saved
                .iter()
                .map(|saved| {
                    let mut scene = Map::new();
                    bridge::encode_scene_into(&mut scene, &saved.scene);
                    Scenario {
                        id: saved.id.clone(),
                        number: saved.number,
                        revision: saved.revision,
                        values: stored(&saved.values),
                        summary: saved.summary.clone(),
                        scene,
                        origin: match saved.origin {
                            Origin::Save => StoredOrigin::Save,
                            Origin::Fork => StoredOrigin::Fork,
                            Origin::Restore => StoredOrigin::Restore,
                        },
                        from: saved.from,
                    }
                })
                .collect()
        };
        if live.touched.is_empty() && saved.is_empty() {
            self.file.records.remove(key);
            return;
        }
        let stamp = self
            .file
            .records
            .values()
            .map(|record| record.stamp)
            .max()
            .unwrap_or(0)
            + 1;
        self.file.records.insert(
            key.to_owned(),
            Record {
                schema: SCHEMA,
                revision: live.revision,
                values: stored(&live.values),
                touched: live.touched.iter().cloned().collect(),
                saved,
                stamp,
            },
        );
        while self.file.records.len() > MAX_RECORDS {
            let Some(oldest) = self
                .file
                .records
                .iter()
                .min_by_key(|(_, record)| record.stamp)
                .map(|(key, _)| key.clone())
            else {
                break;
            };
            self.file.records.remove(&oldest);
        }
    }

    pub(crate) fn forget(&mut self, prefix: &str) {
        self.file.records.retain(|key, _| !key.starts_with(prefix));
    }

    pub(crate) fn write(&mut self) {
        self.file.version = VERSION;
        let Ok(mut bytes) = serde_json::to_vec(&self.file) else {
            return;
        };
        bytes.push(b'\n');
        if bytes.len() as u64 <= FILE_MAX_BYTES {
            let _ = crate::preferences::write_atomic(&self.path, &bytes, "scenarios");
        }
    }
}
