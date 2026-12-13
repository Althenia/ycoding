use super::{Item, Payload, lock};
use std::{
    collections::HashMap,
    ops::Deref,
    sync::{Arc, Mutex},
    time::Instant,
};
use ycoding_schema::LosslessString;

pub(super) const MAX_SESSION_BYTES: usize = 64 * 1024 * 1024;
pub(super) const MAX_FEED_BYTES: usize = 128 * 1024 * 1024;

#[derive(Default)]
pub(super) struct Budget {
    total: usize,
    sessions: HashMap<LosslessString, usize>,
}

impl Budget {
    fn reserve(&mut self, item: &Item, bytes: usize) -> bool {
        if bytes > MAX_FEED_BYTES - self.total {
            return false;
        }
        if let Some(key) = session_key(item) {
            if bytes > MAX_SESSION_BYTES {
                return false;
            }
            if let Some(used) = self.sessions.get_mut(key) {
                if bytes > MAX_SESSION_BYTES - *used {
                    return false;
                }
                *used += bytes;
            } else {
                self.sessions.insert(key.clone(), bytes);
            }
        }
        self.total += bytes;
        true
    }

    fn release(&mut self, item: &Item, bytes: usize) {
        self.total -= bytes;
        if let Some(key) = session_key(item) {
            let used = self.sessions.get_mut(key).expect("reserved session");
            *used -= bytes;
            if *used == 0 {
                self.sessions.remove(key);
            }
        }
    }

    #[cfg(test)]
    pub(super) fn usage(&self) -> (usize, usize) {
        (self.total, self.sessions.len())
    }
}

fn session_key(item: &Item) -> Option<&LosslessString> {
    match &item.payload {
        Payload::Durable(event) => Some(&event.aggregate_id),
        Payload::Ephemeral(event) => event.session.as_ref().map(|id| id.as_lossless()),
    }
}

pub(super) type Buffered = Arc<Resident>;

pub(super) struct Resident {
    pub(super) item: Arc<Item>,
    pub(super) published: Instant,
    pub(super) bytes: usize,
    pub(super) streaming: bool,
    budget: Option<Arc<Mutex<Budget>>>,
}

impl Resident {
    pub(super) fn new(
        item: Item,
        bytes: usize,
        streaming: bool,
        budget: &Arc<Mutex<Budget>>,
    ) -> Buffered {
        let reserved = lock(budget).reserve(&item, bytes);
        Arc::new(Self {
            item: Arc::new(item),
            published: Instant::now(),
            bytes,
            streaming,
            budget: reserved.then(|| budget.clone()),
        })
    }

    pub(super) fn admitted(&self) -> bool {
        self.budget.is_some()
    }
}

impl Deref for Resident {
    type Target = Item;
    fn deref(&self) -> &Item {
        &self.item
    }
}

impl Drop for Resident {
    fn drop(&mut self) {
        if let Some(budget) = &self.budget {
            lock(budget).release(&self.item, self.bytes);
        }
    }
}
