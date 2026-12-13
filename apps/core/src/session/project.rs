use super::{
    cow_btree::{CowBTreeMap, CowBTreeSet},
    index::{SessionEntry, SessionKey},
    store::Service,
};
use std::{cmp::Reverse, collections::BTreeSet, ops::Bound, path::Path, sync::Arc};
use ycoding_schema::{
    DomainDecode, JsonValue, LosslessString, project as contract, schema::NonNegativeInt,
};
use ycoding_store::{
    Error, KeyPart,
    project::{Directory, DirectoryTable, Project, ProjectTable},
    session::{self, SessionTable},
    tuple_key,
};

pub struct InventoryQuery {
    pub limit: usize,
    pub search: Option<LosslessString>,
    pub after: Option<contract::InventoryAnchor>,
}

pub struct InventoryPage {
    pub data: Vec<contract::InventoryEntry>,
    pub next: Option<contract::InventoryAnchor>,
}

type Place = (LosslessString, LosslessString);
type InventoryKey = (SessionKey, SessionKey, SessionKey);
type ListingKey = (Reverse<i64>, SessionKey);

#[derive(Clone, Default)]
pub(super) struct ProjectIndex {
    projects: CowBTreeMap<LosslessString, Arc<Project>>,
    order: CowBTreeMap<ListingKey, Arc<Project>>,
    directories: CowBTreeMap<LosslessString, CowBTreeMap<ListingKey, Arc<Directory>>>,
    directory_keys: CowBTreeMap<Vec<u8>, Place>,
    places: CowBTreeMap<LosslessString, CowBTreeMap<LosslessString, Activity>>,
    candidates: CowBTreeMap<InventoryKey, Arc<InventoryCandidate>>,
    search: CowBTreeMap<u32, CowBTreeSet<InventoryKey>>,
}

#[derive(Clone, Default)]
struct Activity {
    directory: Option<Arc<Directory>>,
    times: CowBTreeMap<i64, u64>,
    count: u64,
}

#[derive(Clone)]
struct InventoryCandidate {
    project_id: LosslessString,
    project_name: Option<LosslessString>,
    project_worktree: LosslessString,
    directory: LosslessString,
    strategy: Option<LosslessString>,
    sessions: u64,
    time_active: i64,
    search_directory: String,
    search_name: Option<String>,
}

fn ordered(value: &LosslessString) -> SessionKey {
    SessionKey::new(value.clone(), text(value))
}

impl InventoryCandidate {
    fn grams(&self) -> BTreeSet<u32> {
        std::iter::once(self.search_directory.as_str())
            .chain(self.search_name.as_deref())
            .flat_map(|s| (1..=3).flat_map(move |width| grams(s.as_bytes(), width)))
            .collect()
    }
}

impl ProjectIndex {
    pub(super) fn recorded(&self, id: &LosslessString) -> bool {
        self.projects.contains_key(id)
    }

    pub(super) fn project(&mut self, id: &LosslessString, row: Option<Project>) {
        let previous = self.projects.remove(id);
        let moved = previous.as_ref().map(|p| (&p.worktree, &p.name))
            != row.as_ref().map(|p| (&p.worktree, &p.name));
        if let Some(old) = previous {
            self.order.remove(&(Reverse(old.time_updated), ordered(id)));
            if moved && let Some(places) = self.places.get(id).cloned() {
                for dir in places.keys() {
                    self.remove_candidate(&(ordered(&old.worktree), ordered(id), ordered(dir)));
                }
            }
        }
        if let Some(project) = row {
            let project = Arc::new(project);
            self.order.insert(
                (Reverse(project.time_updated), ordered(id)),
                project.clone(),
            );
            self.projects.insert(id.clone(), project);
            if moved && let Some(places) = self.places.get(id).cloned() {
                for dir in places.keys() {
                    self.refresh(id, dir);
                }
            }
        }
    }

    pub(super) fn directory(&mut self, key: &[u8], row: Option<Directory>) {
        if let Some((id, dir)) = self.directory_keys.remove(key) {
            if let Some(old) = self.activity(&id, &dir).directory.take()
                && let Some(dirs) = self.directories.get_mut(&id)
            {
                dirs.remove(&(Reverse(old.time_created), ordered(&dir)));
                if dirs.is_empty() {
                    self.directories.remove(&id);
                }
            }
            if row.is_none() {
                self.refresh(&id, &dir);
            }
        }
        if let Some(row) = row {
            let id = row.project_id.clone();
            let dir = row.directory.clone();
            let row = Arc::new(row);
            self.directory_keys
                .insert(key.to_vec(), (id.clone(), dir.clone()));
            self.activity(&id, &dir).directory = Some(row.clone());
            let mut dirs = self.directories.remove(&id).unwrap_or_default();
            dirs.insert((Reverse(row.time_created), ordered(&dir)), row);
            self.directories.insert(id.clone(), dirs);
            self.refresh(&id, &dir);
        }
    }

    fn activity(&mut self, id: &LosslessString, dir: &LosslessString) -> &mut Activity {
        if !self.places.contains_key(id) {
            self.places.insert(id.clone(), CowBTreeMap::new());
        }
        let places = self.places.get_mut(id).expect("project places");
        if !places.contains_key(dir) {
            places.insert(dir.clone(), Activity::default());
        }
        places.get_mut(dir).expect("directory activity")
    }

    pub(super) fn session(&mut self, old: Option<&SessionEntry>, new: Option<&SessionEntry>) {
        fn place(entry: &SessionEntry) -> (&LosslessString, &LosslessString, i64) {
            (
                entry.info.project_id.as_lossless(),
                entry.info.location.directory.as_lossless(),
                entry.updated,
            )
        }
        let old = old.map(place);
        let new = new.map(place);
        if old == new {
            return;
        }
        if let Some((id, dir, time)) = old {
            let state = self.activity(id, dir);
            state.count -= 1;
            let n = state.times.get_mut(&time).expect("indexed session time");
            *n -= 1;
            if *n == 0 {
                state.times.remove(&time);
            }
            if !new.is_some_and(|(p, d, _)| id == p && dir == d) {
                self.refresh(id, dir);
            }
        }
        if let Some((id, dir, time)) = new {
            let state = self.activity(id, dir);
            state.count += 1;
            if let Some(n) = state.times.get_mut(&time) {
                *n += 1;
            } else {
                state.times.insert(time, 1);
            }
            self.refresh(id, dir);
        }
    }

    fn remove_candidate(&mut self, key: &InventoryKey) {
        if let Some(candidate) = self.candidates.remove(key) {
            for gram in candidate.grams() {
                if let Some(items) = self.search.get_mut(&gram) {
                    items.remove(key);
                    if items.is_empty() {
                        self.search.remove(&gram);
                    }
                }
            }
        }
    }

    fn refresh(&mut self, id: &LosslessString, dir: &LosslessString) {
        let Some(places) = self.places.get(id) else {
            return;
        };
        let Some(state) = places.get(dir) else { return };
        let key = self
            .projects
            .get(id)
            .map(|p| (ordered(&p.worktree), ordered(id), ordered(dir)));
        if state.count == 0 && state.directory.is_none() {
            let places = self.places.get_mut(id).expect("project places");
            places.remove(dir);
            if places.is_empty() {
                self.places.remove(id);
            }
            if let Some(key) = key {
                self.remove_candidate(&key);
            }
            return;
        }
        let Some(key) = key else { return };
        let project = self.projects.get(id).expect("recorded project");
        let row = state.directory.as_deref();
        let time_active = state
            .times
            .last_key_value()
            .map_or(0, |(time, _)| *time)
            .max(row.map_or(0, |d| d.time_created));
        let strategy = row.and_then(|d| d.strategy.clone());
        if let Some(candidate) = self.candidates.get_mut(&key) {
            let candidate = Arc::make_mut(candidate);
            candidate.strategy = strategy;
            candidate.sessions = state.count;
            candidate.time_active = time_active;
            return;
        }
        let candidate = InventoryCandidate {
            project_id: id.clone(),
            project_name: project.name.clone(),
            project_worktree: project.worktree.clone(),
            directory: dir.clone(),
            strategy,
            sessions: state.count,
            time_active,
            search_directory: key.2.text().to_ascii_lowercase(),
            search_name: project
                .name
                .as_ref()
                .map(|name| text(name).to_ascii_lowercase()),
        };
        for gram in candidate.grams() {
            if let Some(items) = self.search.get_mut(&gram) {
                items.insert(key.clone());
            } else {
                let mut items = CowBTreeSet::new();
                items.insert(key.clone());
                self.search.insert(gram, items);
            }
        }
        self.candidates.insert(key, Arc::new(candidate));
    }

    fn page(&self, query: &InventoryQuery) -> Result<InventoryPage, Error> {
        let after = query.after.as_ref().map(|a| {
            (
                ordered(a.project_worktree.as_lossless()),
                ordered(a.project_id.as_lossless()),
                ordered(a.directory.as_lossless()),
            )
        });
        let bounds = (
            after.as_ref().map_or(Bound::Unbounded, Bound::Excluded),
            Bound::Unbounded,
        );
        let search = query
            .search
            .as_ref()
            .map(|s| text(s).trim().to_ascii_lowercase())
            .unwrap_or_default();
        if search.is_empty() {
            return inventory_page(
                self.candidates.range(bounds).map(|(_, v)| v.as_ref()),
                query,
            );
        }
        let empty = CowBTreeSet::new();
        let postings = grams(search.as_bytes(), search.len().min(3))
            .map(|gram| self.search.get(&gram).unwrap_or(&empty))
            .min_by_key(|rows| rows.len())
            .unwrap_or(&empty);
        inventory_page(
            postings
                .range(bounds)
                .filter_map(|key| self.candidates.get(key))
                .map(Arc::as_ref)
                .filter(|c| {
                    c.search_directory.contains(&search)
                        || c.search_name
                            .as_ref()
                            .is_some_and(|name| name.contains(&search))
                }),
            query,
        )
    }
}

impl Service {
    pub fn project_list(&self) -> Result<Vec<contract::Info>, Error> {
        self.index_snapshot()?
            .projects
            .order
            .values()
            .map(|p| project_info(p))
            .collect()
    }
    pub fn project_directories(
        &self,
        id: &LosslessString,
    ) -> Result<Vec<contract::Directory>, Error> {
        self.index_snapshot()?
            .projects
            .directories
            .get(id)
            .into_iter()
            .flat_map(|dirs| dirs.values())
            .map(|dir| project_directory(dir))
            .collect()
    }
    pub fn project_inventory(&self, query: &InventoryQuery) -> Result<InventoryPage, Error> {
        Ok(check_availability(
            self.index_snapshot()?.projects.page(query)?,
        ))
    }
    pub async fn project_list_staged_async(&self) -> Result<Vec<contract::Info>, Error> {
        self.project_list()
    }
    pub async fn project_directories_staged_async(
        &self,
        id: &LosslessString,
    ) -> Result<Vec<contract::Directory>, Error> {
        self.project_directories(id)
    }
    pub async fn project_inventory_staged_async(
        &self,
        query: &InventoryQuery,
    ) -> Result<InventoryPage, Error> {
        let page = self.index_snapshot()?.projects.page(query)?;
        if page.data.is_empty() {
            return Ok(page);
        }
        crate::exec::spawn_blocking(move || check_availability(page))
            .await
            .map_err(|error| {
                if error.is_overloaded() {
                    Error::QueueFull
                } else {
                    Error::Closed
                }
            })
    }
}

fn grams(bytes: &[u8], width: usize) -> impl Iterator<Item = u32> + '_ {
    bytes.windows(width).map(move |window| {
        window
            .iter()
            .fold(width as u32, |key, byte| (key << 8) | u32::from(*byte))
    })
}

fn inventory_page<'a>(
    mut candidates: impl Iterator<Item = &'a InventoryCandidate>,
    query: &InventoryQuery,
) -> Result<InventoryPage, Error> {
    let page = candidates.by_ref().take(query.limit).collect::<Vec<_>>();
    let has_more = candidates.next().is_some();
    let next = if has_more {
        page.last()
            .map(|candidate| {
                Ok::<_, Error>(contract::InventoryAnchor {
                    project_worktree: ycoding_schema::schema::AbsolutePath::new(
                        candidate.project_worktree.clone(),
                    )
                    .map_err(|error| Error::Record(Box::new(error)))?,
                    project_id: contract::Id::new(candidate.project_id.clone())
                        .map_err(|error| Error::Record(Box::new(error)))?,
                    directory: ycoding_schema::schema::AbsolutePath::new(
                        candidate.directory.clone(),
                    )
                    .map_err(|error| Error::Record(Box::new(error)))?,
                })
            })
            .transpose()?
    } else {
        None
    };
    let data = page
        .into_iter()
        .map(|candidate| {
            let sessions = i64::try_from(candidate.sessions)
                .map_err(|_| Error::Rejected("project session count exceeds supported range"))?;
            let time_active = candidate.time_active.max(0);
            Ok(contract::InventoryEntry {
                project_id: contract::Id::new(candidate.project_id.clone())
                    .map_err(|error| Error::Record(Box::new(error)))?,
                project_name: candidate.project_name.clone(),
                project_worktree: ycoding_schema::schema::AbsolutePath::new(
                    candidate.project_worktree.clone(),
                )
                .map_err(|error| Error::Record(Box::new(error)))?,
                directory: ycoding_schema::schema::AbsolutePath::new(candidate.directory.clone())
                    .map_err(|error| Error::Record(Box::new(error)))?,
                strategy: candidate.strategy.clone(),
                sessions: NonNegativeInt::new(sessions)
                    .map_err(|error| Error::Record(Box::new(error)))?,
                time_active: NonNegativeInt::new(time_active)
                    .map_err(|error| Error::Record(Box::new(error)))?,
                available: false,
            })
        })
        .collect::<Result<Vec<_>, Error>>()?;
    Ok(InventoryPage { data, next })
}

fn check_availability(mut page: InventoryPage) -> InventoryPage {
    for item in &mut page.data {
        item.available = Path::new(&text(item.directory.as_lossless())).is_dir();
    }
    page
}

impl Service {
    pub async fn project_forget(
        &self,
        project_id: &LosslessString,
        directory: &LosslessString,
    ) -> Result<bool, Error> {
        let sessions = self
            .client
            .snapshot()?
            .scan::<SessionTable>(Bound::Unbounded, Bound::Unbounded, usize::MAX)?
            .into_iter()
            .filter(|row| row.project_id == *project_id && row.directory == *directory)
            .map(|row| row.id)
            .collect::<Vec<_>>();
        let project_id = project_id.clone();
        let directory = directory.clone();
        let created = chrono::Utc::now().timestamp_millis();
        self.client
            .submit(move |tx| {
                for id in sessions {
                    if tx.get::<SessionTable>(&super::key(&id))?.is_none() {
                        continue;
                    }
                    let family = super::removal::family(tx, &id)?;
                    super::removal::delete(tx, &family, created)?;
                    for member in family {
                        session::delete(tx, &member)?;
                    }
                }
                tx.delete::<DirectoryTable>(&tuple_key(&[
                    KeyPart::String(&project_id),
                    KeyPart::String(&directory),
                ]))
            })?
            .await
    }

    pub async fn record_project(
        &self,
        project: Project,
        directory: Option<LosslessString>,
    ) -> Result<(), Error> {
        self.client
            .submit(move |tx| {
                if tx.get::<ProjectTable>(&super::key(&project.id))?.is_none() {
                    ProjectTable::insert(tx, &project)?;
                }
                let Some(directory) = directory else {
                    return Ok(());
                };
                let key = tuple_key(&[KeyPart::String(&project.id), KeyPart::String(&directory)]);
                if tx.get::<DirectoryTable>(&key)?.is_none() {
                    tx.put::<DirectoryTable>(&Directory {
                        project_id: project.id.clone(),
                        directory,
                        type_: None,
                        strategy: None,
                        time_created: project.time_created,
                    })?;
                }
                Ok(())
            })?
            .await
    }
}

fn project_info(row: &Project) -> Result<contract::Info, Error> {
    let icon =
        (row.icon_url.is_some() || row.icon_url_override.is_some() || row.icon_color.is_some())
            .then(|| contract::Icon {
                url: row.icon_url.clone(),
                override_: row.icon_url_override.clone(),
                color: row.icon_color.clone(),
            });
    let time = contract::Time {
        created: nonnegative(row.time_created)?,
        updated: nonnegative(row.time_updated)?,
        initialized: row.time_initialized.map(nonnegative).transpose()?,
    };
    Ok(contract::Info {
        id: contract::Id::new(row.id.clone()).map_err(|error| Error::Record(Box::new(error)))?,
        worktree: row.worktree.clone(),
        vcs: row
            .vcs
            .as_ref()
            .map(|value| contract::Vcs::decode(&JsonValue::String(value.clone())))
            .transpose()
            .map_err(|error| Error::Record(Box::new(error)))?,
        name: row.name.clone(),
        icon,
        commands: row
            .commands
            .as_ref()
            .map(|commands| commands.domain())
            .transpose()?,
        time,
        sandboxes: row.sandboxes.clone(),
    })
}

fn project_directory(row: &Directory) -> Result<contract::Directory, Error> {
    Ok(contract::Directory {
        directory: ycoding_schema::schema::AbsolutePath::new(row.directory.clone())
            .map_err(|error| Error::Record(Box::new(error)))?,
        strategy: row.strategy.clone(),
    })
}

fn nonnegative(value: i64) -> Result<NonNegativeInt, Error> {
    NonNegativeInt::new(value).map_err(|error| Error::Record(Box::new(error)))
}

fn text(value: &LosslessString) -> String {
    String::from_utf16_lossy(&value.code_units().collect::<Vec<_>>())
}
