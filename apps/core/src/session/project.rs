use super::store::Service;
use std::{
    cmp::Ordering,
    collections::{BTreeMap, HashMap, HashSet},
    ops::Bound,
    path::Path,
    sync::Arc,
};
use ycoding_schema::{
    DomainDecode, JsonValue, LosslessString, project as contract, schema::NonNegativeInt,
};
use ycoding_store::{
    Error, KeyPart, Snapshot,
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

impl Service {
    pub fn project_list(&self) -> Result<Vec<contract::Info>, Error> {
        let mut rows = self.client.snapshot()?.scan::<ProjectTable>(
            Bound::Unbounded,
            Bound::Unbounded,
            usize::MAX,
        )?;
        rows.sort_by(|left, right| {
            right
                .time_updated
                .cmp(&left.time_updated)
                .then_with(|| text_order(&left.id, &right.id))
        });
        rows.iter().map(project_info).collect()
    }

    pub fn project_directories(
        &self,
        project_id: &LosslessString,
    ) -> Result<Vec<contract::Directory>, Error> {
        let mut rows = self
            .client
            .snapshot()?
            .scan::<DirectoryTable>(Bound::Unbounded, Bound::Unbounded, usize::MAX)?
            .into_iter()
            .filter(|row| row.project_id == *project_id)
            .collect::<Vec<_>>();
        rows.sort_by(|left, right| {
            right
                .time_created
                .cmp(&left.time_created)
                .then_with(|| text_order(&left.directory, &right.directory))
        });
        rows.iter().map(project_directory).collect()
    }

    pub fn project_inventory(&self, query: &InventoryQuery) -> Result<InventoryPage, Error> {
        let snapshot = self.client.snapshot()?;
        let source = ProjectSource::load(&snapshot)?;
        drop(snapshot);
        Ok(check_availability(inventory_page(
            &source.candidates(),
            None,
            query,
        )?))
    }

    pub async fn project_list_staged_async(&self) -> Result<Vec<contract::Info>, Error> {
        Ok(self.pipeline.projects().await?.projects.as_ref().clone())
    }

    pub async fn project_directories_staged_async(
        &self,
        project_id: &LosslessString,
    ) -> Result<Vec<contract::Directory>, Error> {
        Ok(self
            .pipeline
            .projects()
            .await?
            .directories_by_project
            .get(project_id)
            .cloned()
            .unwrap_or_default())
    }

    pub async fn project_inventory_staged_async(
        &self,
        query: &InventoryQuery,
    ) -> Result<InventoryPage, Error> {
        let projects = self.pipeline.inventory().await?;
        let page = inventory_page(
            &projects.inventory_candidates,
            Some(&projects.inventory_search),
            query,
        )?;
        if page.data.is_empty() {
            return Ok(page);
        }
        crate::exec::spawn_read_blocking(move || check_availability(page))
            .await
            .map_err(|_| Error::Closed)
    }
}

type Place = (LosslessString, LosslessString);
type SessionPlace = (Place, i64);
type SearchIndex = HashMap<u32, Vec<usize>>;

pub(super) struct ProjectSource {
    projects: Vec<Project>,
    directories: Vec<Directory>,
    sessions: HashMap<Vec<u8>, SessionPlace>,
    activity: HashMap<Place, (u64, BTreeMap<i64, u64>)>,
}

pub(super) struct StagedProjects {
    pub projects: Arc<Vec<contract::Info>>,
    pub directories_by_project: Arc<HashMap<LosslessString, Vec<contract::Directory>>>,
    inventory_candidates: Arc<Vec<InventoryCandidate>>,
    inventory_search: Arc<SearchIndex>,
    pub recorded_projects: Arc<HashSet<LosslessString>>,
}

impl ProjectSource {
    pub(super) fn load(snapshot: &Snapshot) -> Result<Self, Error> {
        let mut source = Self {
            projects: Vec::new(),
            directories: Vec::new(),
            sessions: HashMap::new(),
            activity: HashMap::new(),
        };
        source.load_projects(snapshot)?;
        for row in snapshot.scan::<SessionTable>(Bound::Unbounded, Bound::Unbounded, usize::MAX)? {
            source.set_session(
                super::key(&row.id),
                Some(((row.project_id, row.directory), row.time_updated)),
            );
        }
        Ok(source)
    }

    pub(super) fn load_projects(&mut self, snapshot: &Snapshot) -> Result<(), Error> {
        let mut projects =
            snapshot.scan::<ProjectTable>(Bound::Unbounded, Bound::Unbounded, usize::MAX)?;
        let mut directories =
            snapshot.scan::<DirectoryTable>(Bound::Unbounded, Bound::Unbounded, usize::MAX)?;
        projects.sort_by(|left, right| {
            right
                .time_updated
                .cmp(&left.time_updated)
                .then_with(|| text_order(&left.id, &right.id))
        });
        directories.sort_by(|left, right| {
            right
                .time_created
                .cmp(&left.time_created)
                .then_with(|| text_order(&left.directory, &right.directory))
        });
        self.projects = projects;
        self.directories = directories;
        Ok(())
    }

    pub(super) fn update_session(
        &mut self,
        snapshot: &Snapshot,
        key: &[u8],
    ) -> Result<bool, Error> {
        let place = snapshot
            .get::<SessionTable>(key)?
            .map(|row| ((row.project_id, row.directory), row.time_updated));
        Ok(self.set_session(key.to_vec(), place))
    }

    fn set_session(&mut self, key: Vec<u8>, place: Option<SessionPlace>) -> bool {
        if self.sessions.get(&key) == place.as_ref() {
            return false;
        }
        if let Some((previous, time)) = self.sessions.remove(&key)
            && let Some((count, times)) = self.activity.get_mut(&previous)
        {
            *count -= 1;
            if *count == 0 {
                self.activity.remove(&previous);
            } else if let std::collections::btree_map::Entry::Occupied(mut frequency) =
                times.entry(time)
            {
                *frequency.get_mut() -= 1;
                if *frequency.get() == 0 {
                    frequency.remove();
                }
            }
        }
        if let Some((place, time)) = place {
            let (count, times) = self.activity.entry(place.clone()).or_default();
            *count += 1;
            *times.entry(time).or_default() += 1;
            self.sessions.insert(key, (place, time));
        }
        true
    }

    pub(super) fn stage(&self, previous: Option<&StagedProjects>) -> Result<StagedProjects, Error> {
        let (projects, directories_by_project, recorded_projects) = if let Some(previous) = previous
        {
            (
                previous.projects.clone(),
                previous.directories_by_project.clone(),
                previous.recorded_projects.clone(),
            )
        } else {
            let projects = self
                .projects
                .iter()
                .map(project_info)
                .collect::<Result<_, _>>()?;
            let mut directories = HashMap::<_, Vec<_>>::new();
            for row in &self.directories {
                directories
                    .entry(row.project_id.clone())
                    .or_default()
                    .push(project_directory(row)?);
            }
            let recorded = self.projects.iter().map(|row| row.id.clone()).collect();
            (
                Arc::new(projects),
                Arc::new(directories),
                Arc::new(recorded),
            )
        };
        let candidates = self.candidates();
        let inventory_search =
            previous
                .filter(|previous| {
                    previous.inventory_candidates.len() == candidates.len()
                        && previous.inventory_candidates.iter().zip(&candidates).all(
                            |(old, new)| {
                                old.search_directory == new.search_directory
                                    && old.search_name == new.search_name
                            },
                        )
                })
                .map_or_else(
                    || Arc::new(search_index(&candidates)),
                    |previous| previous.inventory_search.clone(),
                );
        Ok(StagedProjects {
            projects,
            directories_by_project,
            recorded_projects,
            inventory_candidates: Arc::new(candidates),
            inventory_search,
        })
    }

    fn candidates(&self) -> Vec<InventoryCandidate> {
        let projects = self
            .projects
            .iter()
            .map(|project| (project.id.clone(), project))
            .collect::<HashMap<_, _>>();
        let mut candidates = Vec::<InventoryCandidate>::new();
        let mut indexes = HashMap::<(LosslessString, LosslessString), usize>::new();
        for (project_id, directory, strategy, time_active, sessions) in self
            .directories
            .iter()
            .map(|row| {
                (
                    row.project_id.clone(),
                    row.directory.clone(),
                    row.strategy.clone(),
                    row.time_created,
                    0,
                )
            })
            .chain(
                self.activity
                    .iter()
                    .filter_map(|((project, directory), (count, times))| {
                        Some((
                            project.clone(),
                            directory.clone(),
                            None,
                            *times.last_key_value()?.0,
                            *count,
                        ))
                    }),
            )
        {
            let Some(project) = projects.get(&project_id) else {
                continue;
            };
            let key = (project_id.clone(), directory.clone());
            if let Some(index) = indexes.get(&key) {
                let candidate = &mut candidates[*index];
                if strategy.as_ref().is_some_and(|strategy| {
                    candidate
                        .strategy
                        .as_ref()
                        .is_none_or(|current| text_order(current, strategy).is_lt())
                }) {
                    candidate.strategy = strategy;
                }
                candidate.sessions += sessions;
                candidate.time_active = candidate.time_active.max(time_active);
                continue;
            }
            indexes.insert(key, candidates.len());
            candidates.push(InventoryCandidate {
                project_id,
                project_name: project.name.clone(),
                project_worktree: project.worktree.clone(),
                search_directory: text(&directory).to_ascii_lowercase(),
                search_name: project
                    .name
                    .as_ref()
                    .map(|name| text(name).to_ascii_lowercase()),
                directory,
                strategy,
                sessions,
                time_active,
            });
        }

        candidates.sort_by(|left, right| {
            text_order(&left.project_worktree, &right.project_worktree)
                .then_with(|| text_order(&left.project_id, &right.project_id))
                .then_with(|| text_order(&left.directory, &right.directory))
        });
        candidates
    }
}

fn grams(bytes: &[u8], width: usize) -> impl Iterator<Item = u32> + '_ {
    bytes.windows(width).map(move |window| {
        window
            .iter()
            .fold(width as u32, |key, byte| (key << 8) | u32::from(*byte))
    })
}

fn search_index(candidates: &[InventoryCandidate]) -> SearchIndex {
    let mut index = SearchIndex::new();
    for (position, candidate) in candidates.iter().enumerate() {
        for text in std::iter::once(candidate.search_directory.as_str())
            .chain(candidate.search_name.as_deref())
        {
            for gram in (1..=3).flat_map(|width| grams(text.as_bytes(), width)) {
                let positions = index.entry(gram).or_default();
                if positions.last() != Some(&position) {
                    positions.push(position);
                }
            }
        }
    }
    index
}

fn inventory_page(
    candidates: &[InventoryCandidate],
    index: Option<&SearchIndex>,
    query: &InventoryQuery,
) -> Result<InventoryPage, Error> {
    let start = query.after.as_ref().map_or(0, |anchor| {
        candidates.partition_point(|candidate| {
            text_order(
                &candidate.project_worktree,
                anchor.project_worktree.as_lossless(),
            )
            .then_with(|| text_order(&candidate.project_id, anchor.project_id.as_lossless()))
            .then_with(|| text_order(&candidate.directory, anchor.directory.as_lossless()))
                != Ordering::Greater
        })
    });
    let search = query
        .search
        .as_ref()
        .filter(|search| !search.is_empty())
        .map(|search| text(search).trim().to_ascii_lowercase());
    let postings = index
        .zip(search.as_deref().filter(|search| !search.is_empty()))
        .map(|(index, search)| {
            let positions = grams(search.as_bytes(), search.len().min(3))
                .map(|gram| index.get(&gram).map_or(&[][..], Vec::as_slice))
                .min_by_key(|positions| positions.len())
                .unwrap_or_default();
            &positions[positions.partition_point(|position| *position < start)..]
        });
    let mut candidates = (0..postings.map_or(candidates.len() - start, <[usize]>::len))
        .map(|offset| &candidates[postings.map_or(start + offset, |positions| positions[offset])])
        .filter(|candidate| {
            search.as_ref().is_none_or(|search| {
                candidate.search_directory.contains(search)
                    || candidate
                        .search_name
                        .as_ref()
                        .is_some_and(|name| name.contains(search))
            })
        });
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

fn text_order(left: &LosslessString, right: &LosslessString) -> Ordering {
    char::decode_utf16(left.code_units())
        .map(|character| character.unwrap_or(char::REPLACEMENT_CHARACTER))
        .cmp(
            char::decode_utf16(right.code_units())
                .map(|character| character.unwrap_or(char::REPLACEMENT_CHARACTER)),
        )
        .then_with(|| left.cmp(right))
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
