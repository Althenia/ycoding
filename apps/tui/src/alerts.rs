use crate::decision::{Identity, Kind, Pending};

const KEPT: usize = 200;

#[derive(Clone)]
pub(crate) struct Alert {
    pub identity: Identity,
    pub asker: Option<String>,
    pub who: String,
    pub title: String,
    pub preview: Option<String>,
    pub created: Option<u64>,
}

impl Alert {
    pub(crate) fn new(request: &Pending, name: impl Fn(&str) -> String) -> Self {
        let (asker, who) = request.asker(name);
        Self {
            identity: request.identity.clone(),
            asker,
            who,
            title: request.title.clone(),
            preview: request.list_preview(),
            created: request.created(),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Status {
    Pending,
    Resolved,
    Elsewhere,
}

pub(crate) struct Row {
    pub alert: Alert,
    pub read: bool,
    pub status: Status,
}

struct Entry {
    alert: Alert,
    read: bool,
    resolved: bool,
}

#[derive(Default)]
pub(crate) struct Alerts {
    entries: Vec<Entry>,
}

impl Alerts {
    pub(crate) fn record(&mut self, alert: Alert) {
        self.entry(alert).resolved = false;
        if self.entries.len() > KEPT
            && let Some(oldest) = self.entries.iter().position(|entry| entry.resolved)
        {
            self.entries.remove(oldest);
        }
    }

    pub(crate) fn resolve(&mut self, identity: &Identity) {
        self.set_resolved(identity, true);
    }

    pub(crate) fn resolve_current(&mut self, kind: Kind, session: Option<&str>, open: &[Identity]) {
        for entry in &mut self.entries {
            let identity = &entry.alert.identity;
            if identity.kind == kind
                && identity.owner_session().is_some()
                && identity.owner_session() == session
                && !open.contains(identity)
            {
                entry.resolved = true;
            }
        }
    }

    pub(crate) fn reopen(&mut self, identity: &Identity) {
        self.set_resolved(identity, false);
    }

    pub(crate) fn read(&mut self, alert: Alert) {
        self.entry(alert).read = true;
    }

    pub(crate) fn dismiss(&mut self, identity: &Identity) {
        self.entries
            .retain(|entry| entry.alert.identity != *identity);
    }

    pub(crate) fn rows(&self, pending: Vec<Alert>) -> Vec<Row> {
        let mut rows = pending
            .into_iter()
            .map(|alert| Row {
                read: self.find(&alert.identity).is_some_and(|entry| entry.read),
                status: Status::Pending,
                alert,
            })
            .collect::<Vec<_>>();
        let departed = self
            .entries
            .iter()
            .filter(|entry| {
                !rows
                    .iter()
                    .any(|row| row.alert.identity == entry.alert.identity)
            })
            .map(|entry| Row {
                alert: entry.alert.clone(),
                read: entry.read,
                status: if entry.resolved {
                    Status::Resolved
                } else {
                    Status::Elsewhere
                },
            })
            .collect::<Vec<_>>();
        rows.extend(departed);
        let mut askers: Vec<Option<String>> = Vec::new();
        for row in &rows {
            if !askers.contains(&row.alert.asker) {
                askers.push(row.alert.asker.clone());
            }
        }
        rows.sort_by_key(|row| askers.iter().position(|asker| *asker == row.alert.asker));
        rows
    }

    fn find(&self, identity: &Identity) -> Option<&Entry> {
        self.entries
            .iter()
            .find(|entry| entry.alert.identity == *identity)
    }

    fn set_resolved(&mut self, identity: &Identity, resolved: bool) {
        if let Some(entry) = self
            .entries
            .iter_mut()
            .find(|entry| entry.alert.identity == *identity)
        {
            entry.resolved = resolved;
        }
    }

    fn entry(&mut self, alert: Alert) -> &mut Entry {
        let at = self
            .entries
            .iter()
            .position(|entry| entry.alert.identity == alert.identity);
        match at {
            Some(at) => {
                self.entries[at].alert = alert;
                &mut self.entries[at]
            }
            None => {
                self.entries.push(Entry {
                    alert,
                    read: false,
                    resolved: false,
                });
                let at = self.entries.len() - 1;
                &mut self.entries[at]
            }
        }
    }
}
