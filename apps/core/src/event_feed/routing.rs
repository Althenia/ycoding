use super::{Item, Payload, Queue, Scope};
use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, atomic::Ordering},
};
use ycoding_schema::LosslessString;

#[derive(Default)]
pub(super) struct Registry {
    entries: HashMap<u64, Entry>,
    global: Routes,
    sessions: HashMap<LosslessString, Routes>,
}

struct Entry {
    scope: Scope,
    types: Option<Vec<String>>,
    durable_only: bool,
    queue: Arc<Queue>,
}

#[derive(Default)]
struct Routes {
    all: HashSet<u64>,
    durable: HashSet<u64>,
    types: HashMap<String, HashSet<u64>>,
}

impl Routes {
    fn insert(&mut self, id: u64, types: Option<&[String]>, durable_only: bool) {
        match types {
            Some(types) => {
                for name in types {
                    self.types.entry(name.clone()).or_default().insert(id);
                }
            }
            None if durable_only => {
                self.durable.insert(id);
            }
            None => {
                self.all.insert(id);
            }
        }
    }

    fn remove(&mut self, id: u64, types: Option<&[String]>, durable_only: bool) {
        match types {
            Some(types) => {
                for name in types {
                    if let Some(ids) = self.types.get_mut(name) {
                        ids.remove(&id);
                        if ids.is_empty() {
                            self.types.remove(name);
                        }
                    }
                }
            }
            None if durable_only => {
                self.durable.remove(&id);
            }
            None => {
                self.all.remove(&id);
            }
        }
    }

    fn matching(&self, durable: bool, event_type: Option<&str>, ids: &mut Vec<u64>) {
        ids.extend(self.all.iter().copied());
        if durable {
            ids.extend(self.durable.iter().copied());
        }
        if let Some(matching) = event_type.and_then(|name| self.types.get(name)) {
            ids.extend(matching.iter().copied());
        }
    }

    fn is_empty(&self) -> bool {
        self.all.is_empty() && self.durable.is_empty() && self.types.is_empty()
    }
}

impl Registry {
    pub(super) fn prune(&mut self) {
        let inactive = self
            .entries
            .iter()
            .filter_map(|(id, entry)| (!entry.queue.active.load(Ordering::Acquire)).then_some(*id))
            .collect::<Vec<_>>();
        for id in inactive {
            self.remove(id);
        }
    }
    pub(super) fn len(&self) -> usize {
        self.entries.len()
    }

    pub(super) fn insert(
        &mut self,
        id: u64,
        scope: Scope,
        types: Option<Vec<String>>,
        durable_only: bool,
        queue: Arc<Queue>,
    ) {
        let routes = match &scope {
            Scope::Global => &mut self.global,
            Scope::Session(session) => self
                .sessions
                .entry(session.as_lossless().clone())
                .or_default(),
        };
        routes.insert(id, types.as_deref(), durable_only);
        self.entries.insert(
            id,
            Entry {
                scope,
                types,
                durable_only,
                queue,
            },
        );
    }

    pub(super) fn remove(&mut self, id: u64) {
        let Some(entry) = self.entries.remove(&id) else {
            return;
        };
        match entry.scope {
            Scope::Global => self
                .global
                .remove(id, entry.types.as_deref(), entry.durable_only),
            Scope::Session(session) => {
                if let Some(routes) = self.sessions.get_mut(session.as_lossless()) {
                    routes.remove(id, entry.types.as_deref(), entry.durable_only);
                    if routes.is_empty() {
                        self.sessions.remove(session.as_lossless());
                    }
                }
            }
        }
    }

    pub(super) fn matching(&self, item: &Item) -> Vec<u64> {
        let (durable, session, event_type) = match &item.payload {
            Payload::Durable(event) => (true, Some(&event.aggregate_id), event.type_.as_str()),
            Payload::Ephemeral(event) => (
                false,
                event.session.as_ref().map(|session| session.as_lossless()),
                Some(event.data.name()),
            ),
        };
        let mut ids = Vec::new();
        self.global.matching(durable, event_type, &mut ids);
        if let Some(routes) = session.and_then(|id| self.sessions.get(id)) {
            routes.matching(durable, event_type, &mut ids);
        }
        if !durable {
            ids.retain(|id| {
                self.entries
                    .get(id)
                    .is_some_and(|entry| !entry.durable_only)
            });
        }
        ids
    }

    pub(super) fn queue(&self, id: u64) -> Option<&Arc<Queue>> {
        self.entries.get(&id).map(|entry| &entry.queue)
    }
}
