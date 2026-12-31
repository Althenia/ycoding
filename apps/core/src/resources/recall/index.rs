use super::{
    SearchControl,
    analysis::{self, ANALYZER, REVISION},
    candidate::Reason,
    document::{Activation, Document, Kind, Scope, Status},
    error::Error,
    markdown,
};
use std::{
    cmp::Reverse,
    collections::{BTreeSet, BinaryHeap, HashMap, HashSet},
    fs,
    io::Write,
    ops::Bound,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, RwLock},
    time::Instant,
};
use tantivy::{
    Directory, Index, IndexReader, IndexWriter, ReloadPolicy, Searcher, TantivyDocument, Term,
    collector::DocSetCollector,
    directory::{
        INDEX_WRITER_LOCK, Lock, META_LOCK, ManagedDirectory, MmapDirectory, TerminatingWrite,
    },
    query::{
        AllQuery, BooleanQuery, BoostQuery, EnableScoring, Occur, PhraseQuery, Query, RangeQuery,
        TermQuery,
    },
    schema::{
        FAST, Field, INDEXED, IndexRecordOption, STORED, STRING, Schema, TextFieldIndexing,
        TextOptions, Value,
    },
};

const WRITER_HEAP: usize = 15_000_000;
const MANIFEST: &str = "meta.json";
const INTERRUPTED: &str = ".meta.json.interrupted";
const KW_PHRASE_SEP: &str = "__kwsep__";
const TEXT_FIELDS: [(&str, f32); 9] = [
    ("title", 3.0),
    ("headings", 2.5),
    ("tags", 2.0),
    ("keywords", 2.0),
    ("identifiers", 3.0),
    ("description", 2.0),
    ("doc_type", 2.0),
    ("relationships", 0.5),
    ("body", 1.0),
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub scope: Scope,
    pub kind: Kind,
    pub id: String,
    pub hash: String,
}

impl Entry {
    pub fn key(&self) -> String {
        key(self.scope, self.kind, &self.id)
    }
}

pub fn key(scope: Scope, kind: Kind, id: &str) -> String {
    format!("{}\u{1}{}\u{1}{id}", scope.as_str(), kind.as_str())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Publication {
    Unchanged,
    Committed,
    Volatile,
}

#[derive(Clone, Debug, Default)]
pub struct Filter {
    pub kinds: Vec<Kind>,
    pub scopes: Vec<Scope>,
    pub tags: Vec<String>,
    pub types: Vec<String>,
    pub seen: HashSet<String>,
    pub implicit: bool,
    pub now: Option<i64>,
}

#[derive(Clone, Debug)]
pub struct Hit {
    pub key: String,
    pub id: String,
    pub kind: Kind,
    pub scope: Scope,
    pub hash: String,
    pub score: f64,
}

#[derive(Clone, Debug)]
pub struct Meta {
    pub id: String,
    pub kind: Kind,
    pub scope: Scope,
    pub stamp: String,
    pub hash: String,
    pub doc_type: String,
    pub tags: Vec<String>,
    pub manual: bool,
    pub eligible_until: i64,
    pub active: bool,
    pub bytes: usize,
    pub chunk_hashes: Vec<String>,
    pub keyword_phrases: Vec<Vec<String>>,
}

#[derive(Clone)]
struct Fields {
    key: Field,
    stamp: Field,
    hash: Field,
    id: Field,
    kind: Field,
    scope: Field,
    status: Field,
    superseded: Field,
    activation: Field,
    stale: Field,
    bytes: Field,
    x_id: Field,
    x_title: Field,
    x_tag: Field,
    x_tag_raw: Field,
    x_ident: Field,
    x_type: Field,
    chunk_hash: Field,
    kw_phrase_raw: Field,
    kw_phrases: Field,
    text: Vec<(Field, f32)>,
    body: Field,
}

fn schema() -> (Schema, Fields) {
    let mut builder = Schema::builder();
    let text_options = TextOptions::default().set_indexing_options(
        TextFieldIndexing::default()
            .set_tokenizer(ANALYZER)
            .set_index_option(IndexRecordOption::WithFreqsAndPositions),
    );
    let key = builder.add_text_field("key", STRING | STORED | FAST);
    let stamp = builder.add_text_field("stamp", STORED);
    let hash = builder.add_text_field("hash", STORED);
    let id = builder.add_text_field("id", STRING | STORED);
    let kind = builder.add_text_field("kind", STRING | STORED);
    let scope = builder.add_text_field("scope", STRING | STORED);
    let status = builder.add_text_field("status", STRING);
    let superseded = builder.add_text_field("superseded", STRING);
    let activation = builder.add_text_field("activation", STRING | STORED);
    let stale = builder.add_i64_field("stale", INDEXED | FAST | STORED);
    let bytes = builder.add_i64_field("bytes", STORED);
    let x_id = builder.add_text_field("x_id", STRING);
    let x_title = builder.add_text_field("x_title", STRING);
    let x_tag = builder.add_text_field("x_tag", STRING);
    let x_tag_raw = builder.add_text_field("x_tag_raw", STRING | STORED);
    let x_ident = builder.add_text_field("x_ident", STRING);
    let x_type = builder.add_text_field("x_type", STRING | STORED);
    let chunk_hash = builder.add_text_field("chunk_hash", STORED);
    let kw_phrase_raw = builder.add_text_field("kw_phrase_raw", STORED);
    let kw_phrases = builder.add_text_field("kw_phrases", text_options.clone());
    let text: Vec<_> = TEXT_FIELDS
        .iter()
        .map(|(name, boost)| (builder.add_text_field(name, text_options.clone()), *boost))
        .collect();
    let body = text.last().unwrap().0;
    (
        builder.build(),
        Fields {
            key,
            stamp,
            hash,
            id,
            kind,
            scope,
            status,
            superseded,
            activation,
            stale,
            bytes,
            x_id,
            x_title,
            x_tag,
            x_tag_raw,
            x_ident,
            x_type,
            chunk_hash,
            kw_phrase_raw,
            kw_phrases,
            text,
            body,
        },
    )
}

pub fn injected_bytes(doc: &Document) -> usize {
    doc.fields.title.len() + doc.fields.description.len() + doc.fields.body.len()
}

pub fn stamp(hash: &str) -> String {
    format!("{REVISION}:tags3:{hash}")
}

fn kind_of(value: &str) -> Option<Kind> {
    match value {
        "concept" => Some(Kind::Concept),
        "skill" => Some(Kind::Skill),
        "experience" => Some(Kind::Experience),
        _ => None,
    }
}

fn scope_of(value: &str) -> Option<Scope> {
    match value {
        "workspace" => Some(Scope::Workspace),
        "project" => Some(Scope::Project),
        "knowledge" => Some(Scope::Knowledge),
        _ => None,
    }
}

#[derive(Clone, Default)]
struct Catalog {
    records: HashMap<String, Meta>,
    phrases: HashMap<String, HashMap<Vec<String>, HashSet<String>>>,
    manifest: Option<Arc<fs::File>>,
}

impl Catalog {
    fn remove(&mut self, key: &str) {
        let Some(meta) = self.records.remove(key) else {
            return;
        };
        for phrase in meta.keyword_phrases {
            let prefix = &phrase[0];
            if let Some(index) = self.phrases.get_mut(prefix) {
                if let Some(keys) = index.get_mut(&phrase) {
                    keys.remove(key);
                    if keys.is_empty() {
                        index.remove(&phrase);
                    }
                }
                if index.is_empty() {
                    self.phrases.remove(prefix);
                }
            }
        }
    }
    fn insert(&mut self, key: String, meta: Meta) {
        self.remove(&key);
        for phrase in &meta.keyword_phrases {
            self.phrases
                .entry(phrase[0].clone())
                .or_default()
                .entry(phrase.clone())
                .or_default()
                .insert(key.clone());
        }
        self.records.insert(key, meta);
    }
}

impl Filter {
    pub(super) fn permits(&self, meta: &Meta) -> bool {
        !self.seen.contains(&meta.hash)
            && (self.kinds.is_empty() || self.kinds.contains(&meta.kind))
            && (self.scopes.is_empty() || self.scopes.contains(&meta.scope))
            && (self.types.is_empty() || self.types.contains(&meta.doc_type))
            && self.tags.iter().all(|t| meta.tags.contains(t))
            && !(self.implicit && meta.manual)
            && self
                .now
                .is_none_or(|now| meta.active && now <= meta.eligible_until)
    }
}

struct Ranking<'a> {
    searcher: Searcher,
    catalog: Arc<Catalog>,
    control: SearchControl<'a>,
    filter: &'a Filter,
    permitted: Option<&'a dyn Fn(&str) -> bool>,
    limit: usize,
}

impl Ranking<'_> {
    fn allowed(&self, meta: &Meta) -> bool {
        self.permitted.is_none_or(|allowed| allowed(&meta.id))
    }
    fn matches(&self, query: &dyn Query, exact: bool) -> Option<Vec<Hit>> {
        if !self.control.active() {
            return None;
        }
        let weight = query
            .weight(EnableScoring::enabled_from_searcher(&self.searcher))
            .ok()?;
        let mut accepted = BinaryHeap::new();
        let mut declined = BinaryHeap::new();
        let mut key = String::new();
        for reader in self.searcher.segment_readers() {
            let keys = reader.fast_fields().str("key").ok()??;
            let mut scorer = weight.scorer(reader, 1.0).ok()?;
            let scorer = scorer.as_mut();
            while scorer.doc() != tantivy::TERMINATED {
                if !self.control.active() {
                    return None;
                }
                let id = scorer.doc();
                let score = scorer.score();
                scorer.advance();
                if reader.is_deleted(id) {
                    continue;
                }
                if !keys
                    .term_ords(id)
                    .next()
                    .is_some_and(|ord| keys.ord_to_str(ord, &mut key).unwrap_or(false))
                {
                    return None;
                }
                let Some((key, meta)) = self.catalog.records.get_key_value(&key) else {
                    continue;
                };
                if self.filter.seen.contains(&meta.hash) {
                    continue;
                }
                let (heap, limit) = if self.allowed(meta) {
                    (&mut accepted, self.limit)
                } else {
                    (&mut declined, 64)
                };
                let score = if exact { 1.0 } else { score };
                if limit == 0 || !score.is_finite() || score < 0.0 {
                    continue;
                }
                let candidate = (Reverse(score.to_bits()), meta.id.as_str(), key.as_str());
                if heap.len() < limit {
                    heap.push(candidate);
                } else if let Some(mut worst) = heap.peek_mut()
                    && candidate < *worst
                {
                    *worst = candidate;
                }
            }
        }
        Some(
            accepted
                .into_sorted_vec()
                .into_iter()
                .chain(declined.into_sorted_vec())
                .map(|(Reverse(bits), id, key)| {
                    let meta = &self.catalog.records[key];
                    Hit {
                        key: key.to_owned(),
                        id: id.to_owned(),
                        kind: meta.kind,
                        scope: meta.scope,
                        hash: meta.hash.clone(),
                        score: f64::from(f32::from_bits(bits)),
                    }
                })
                .collect(),
        )
    }
    fn matched_keyword_phrases(
        &self,
        positioned: &[(usize, String)],
    ) -> (Vec<Vec<String>>, HashSet<String>) {
        let mut seen = BTreeSet::new();
        let mut hits = HashSet::new();
        for (i, (_, word)) in positioned.iter().enumerate() {
            if !self.control.active() {
                return Default::default();
            }
            let Some(index) = self.catalog.phrases.get(word) else {
                continue;
            };
            for (phrase, keys) in index {
                if phrase.len() > positioned.len() - i
                    || seen.contains(phrase)
                    || !positioned[i..]
                        .iter()
                        .zip(phrase)
                        .all(|((_, term), part)| term == part)
                {
                    continue;
                }
                for key in keys {
                    if !self.control.active() {
                        return Default::default();
                    }
                    let meta = &self.catalog.records[key];
                    if self.filter.permits(meta) && self.allowed(meta) {
                        hits.insert(key.clone());
                        seen.insert(phrase.clone());
                    }
                }
            }
        }
        (seen.into_iter().collect(), hits)
    }
}

struct Store {
    index: Index,
    reader: IndexReader,
    fields: Fields,
    docs: RwLock<Arc<Catalog>>,
    path: Option<PathBuf>,
}

fn open_manifest(path: &Path) -> Result<Arc<fs::File>, Error> {
    let target = path.join(MANIFEST);
    if !fs::symlink_metadata(path)?.is_dir() || !fs::symlink_metadata(&target)?.is_file() {
        return Err(Error::Busy);
    }
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = options.open(target)?;
    if !file.metadata()?.is_file() {
        return Err(Error::Busy);
    }
    Ok(Arc::new(file))
}

#[cfg(unix)]
fn file_id(file: &fs::File) -> Result<(u64, u64, u64), Error> {
    use std::os::unix::fs::MetadataExt;
    let meta = file.metadata()?;
    Ok((meta.dev(), meta.ino(), meta.nlink()))
}

#[cfg(windows)]
fn file_id(file: &fs::File) -> Result<(u64, u64, u64), Error> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
    };
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    Ok((
        u64::from(info.dwVolumeSerialNumber),
        u64::from(info.nFileIndexHigh) << 32 | u64::from(info.nFileIndexLow),
        u64::from(info.nNumberOfLinks),
    ))
}

fn open_directory(path: &Path) -> Result<Index, Error> {
    std::fs::create_dir_all(path)?;
    let (schema, _) = schema();
    let index = Index::open_or_create(MmapDirectory::open(path)?, schema)?;
    Ok(index)
}

impl Store {
    fn new(index: Index, path: Option<PathBuf>) -> Result<Self, Error> {
        index.tokenizers().register(ANALYZER, analysis::analyzer());
        let (_, fields) = schema();
        let reader = index
            .reader_builder()
            .reload_policy(ReloadPolicy::Manual)
            .try_into()?;
        let store = Self {
            index,
            reader,
            fields,
            docs: RwLock::default(),
            path,
        };
        store.scan()?;
        Ok(store)
    }

    fn volatile() -> Result<Self, Error> {
        let (schema, _) = schema();
        Self::new(Index::create_in_ram(schema), None)
    }

    fn persistent(path: &Path) -> Result<Self, Error> {
        Self::new(open_directory(path)?, Some(path.to_owned()))
    }

    fn scan(&self) -> Result<(), Error> {
        let searcher = self.reader.searcher();
        let mut docs = Catalog {
            manifest: self.path.as_deref().map(open_manifest).transpose()?,
            ..Default::default()
        };
        let inactive = BooleanQuery::new(vec![
            (
                Occur::Should,
                Box::new(TermQuery::new(
                    Term::from_field_text(self.fields.status, "inactive"),
                    IndexRecordOption::Basic,
                )),
            ),
            (
                Occur::Should,
                Box::new(TermQuery::new(
                    Term::from_field_text(self.fields.superseded, "1"),
                    IndexRecordOption::Basic,
                )),
            ),
        ]);
        let inactive = searcher.search(&inactive, &DocSetCollector)?;
        for address in searcher.search(&AllQuery, &DocSetCollector)? {
            let Ok(doc) = searcher.doc::<TantivyDocument>(address) else {
                crate::skip::report("recall index", "", crate::skip::UNREADABLE);
                continue;
            };
            if let Some((key, mut meta)) = self.meta(&doc) {
                meta.active = !inactive.contains(&address);
                docs.insert(key, meta);
            }
        }
        *self
            .docs
            .write()
            .map_err(|_| Error::Index("poisoned".into()))? = Arc::new(docs);
        Ok(())
    }

    fn text(&self, doc: &TantivyDocument, field: Field) -> String {
        doc.get_first(field)
            .and_then(|value| value.as_str())
            .unwrap_or_default()
            .to_owned()
    }

    fn meta(&self, doc: &TantivyDocument) -> Option<(String, Meta)> {
        let f = &self.fields;
        let tags = doc
            .get_all(f.x_tag_raw)
            .filter_map(|value| value.as_str().map(str::to_owned))
            .collect();
        let chunk_hashes = doc
            .get_all(f.chunk_hash)
            .filter_map(|value| value.as_str().map(str::to_owned))
            .collect();
        let keyword_phrases = doc
            .get_all(f.kw_phrase_raw)
            .filter_map(|value| value.as_str())
            .map(|raw| raw.split(' ').map(str::to_owned).collect::<Vec<_>>())
            .filter(|tokens| tokens.len() >= 2)
            .collect();
        Some((
            self.text(doc, f.key),
            Meta {
                id: self.text(doc, f.id),
                kind: kind_of(&self.text(doc, f.kind))?,
                scope: scope_of(&self.text(doc, f.scope))?,
                stamp: self.text(doc, f.stamp),
                hash: self.text(doc, f.hash),
                doc_type: self.text(doc, f.x_type),
                tags,
                manual: self.text(doc, f.activation) == "manual",
                eligible_until: doc
                    .get_first(f.stale)
                    .and_then(|value| value.as_i64())
                    .unwrap_or(i64::MAX),
                active: true,
                bytes: doc
                    .get_first(f.bytes)
                    .and_then(|value| value.as_i64())
                    .map_or(0, |value| value.max(0) as usize),
                chunk_hashes,
                keyword_phrases,
            },
        ))
    }

    fn check_manifest(&self, links: u64) -> Result<(), Error> {
        let Some(path) = &self.path else {
            return Ok(());
        };
        let expected = self
            .docs
            .read()
            .map_err(|_| Error::Busy)?
            .manifest
            .clone()
            .ok_or(Error::Busy)?;
        let current = open_manifest(path)?;
        let identity = file_id(&current)?;
        if identity.2 != links || file_id(&expected)? != identity {
            return Err(Error::Busy);
        }
        Ok(())
    }

    fn publish_repair(&self, rebuilt: &Store, deadline: Instant) -> Result<Self, Error> {
        let path = self.path.as_deref().ok_or(Error::Busy)?;
        let backup = path.join(INTERRUPTED);
        if Instant::now() >= deadline || backup.try_exists()? {
            return Err(Error::Busy);
        }
        self.check_manifest(1)?;
        let directory = self.index.directory();
        let _writer = directory
            .acquire_lock(&INDEX_WRITER_LOCK)
            .map_err(|_| Error::Busy)?;
        let meta_lock = directory
            .acquire_lock(&Lock {
                filepath: META_LOCK.filepath.clone(),
                is_blocking: false,
            })
            .map_err(|_| Error::Busy)?;
        self.check_manifest(1)?;
        let managed = directory.list_managed_files();
        let manifest = Path::new(MANIFEST);
        if !managed.contains(manifest)
            || !fs::symlink_metadata(path.join(".managed.json"))?.is_file()
            || ManagedDirectory::wrap(Box::new(MmapDirectory::open(path)?))?.list_managed_files()
                != managed
            || !matches!(
                self.index.load_metas(),
                Err(tantivy::TantivyError::DataCorruption(_))
            )
        {
            return Err(Error::Busy);
        }
        let source = rebuilt.index.directory();
        let metadata = source
            .atomic_read(manifest)
            .map_err(tantivy::TantivyError::from)?;
        for file in source.list_managed_files() {
            if file == manifest {
                continue;
            }
            if Instant::now() >= deadline || path.join(&file).try_exists()? {
                return Err(Error::Busy);
            }
            let bytes = source
                .open_read(&file)
                .map_err(tantivy::TantivyError::from)?
                .read_bytes()?;
            let mut output = directory
                .open_write(&file)
                .map_err(tantivy::TantivyError::from)?;
            output.write_all(bytes.as_slice())?;
            output.terminate()?;
        }
        self.check_manifest(1)?;
        if Instant::now() >= deadline {
            return Err(Error::Deadline);
        }
        fs::hard_link(path.join(MANIFEST), backup)?;
        directory.sync_directory()?;
        self.check_manifest(2)?;
        if Instant::now() >= deadline
            || !matches!(
                self.index.load_metas(),
                Err(tantivy::TantivyError::DataCorruption(_))
            )
        {
            return Err(Error::Busy);
        }
        directory.atomic_write(manifest, &metadata)?;
        directory.sync_directory()?;
        drop(meta_lock);
        Self::persistent(path)
    }

    fn apply(
        &self,
        removed: &[String],
        upserts: &[Document],
        control: Option<SearchControl<'_>>,
    ) -> Result<(), Error> {
        if control.is_some_and(|search| !search.active()) {
            return Err(Error::Deadline);
        }
        self.check_manifest(1)?;
        let mut writer: IndexWriter =
            self.index
                .writer_with_num_threads(1, WRITER_HEAP)
                .map_err(|error| match error {
                    tantivy::TantivyError::LockFailure(..) => Error::Busy,
                    other => other.into(),
                })?;
        self.check_manifest(1)?;
        if self.path.is_some() {
            let disk = self.index.load_metas()?;
            let searcher = self.reader.searcher();
            let segments = searcher.generation().segments();
            if disk.schema != self.index.schema()
                || disk.segments.len() != segments.len()
                || disk
                    .segments
                    .iter()
                    .any(|s| segments.get(&s.id()) != Some(&s.delete_opstamp()))
            {
                return Err(Error::Busy);
            }
        }
        writer.set_merge_policy(Box::new(tantivy::merge_policy::LogMergePolicy::default()));
        let f = &self.fields;
        for key in removed {
            writer.delete_term(Term::from_field_text(f.key, key));
        }
        let mut built_meta: Vec<(String, Vec<String>, Vec<Vec<String>>)> =
            Vec::with_capacity(upserts.len());
        let mut kw_analyzer = analysis::analyzer();
        for doc in upserts {
            if control.is_some_and(|search| !search.active()) {
                let _ = writer.rollback();
                return Err(Error::Deadline);
            }
            let key = key(doc.scope, doc.kind, &doc.id);
            let (tantivy_doc, chunk_hashes, keyword_phrases) =
                self.build(&key, doc, &mut kw_analyzer);
            writer.delete_term(Term::from_field_text(f.key, &key));
            writer.add_document(tantivy_doc)?;
            built_meta.push((key, chunk_hashes, keyword_phrases));
        }
        if control.is_some_and(|search| !search.active()) {
            let _ = writer.rollback();
            return Err(Error::Deadline);
        }
        self.check_manifest(1)?;
        writer.commit()?;
        drop(writer);
        let manifest = self.path.as_deref().map(open_manifest).transpose()?;
        let mut docs = self
            .docs
            .write()
            .map_err(|_| Error::Index("poisoned".into()))?;
        self.reader.reload()?;
        let docs = Arc::make_mut(&mut *docs);
        docs.manifest = manifest;
        for key in removed {
            docs.remove(key);
        }
        for (doc, (key, chunk_hashes, keyword_phrases)) in upserts.iter().zip(built_meta) {
            docs.insert(
                key,
                Meta {
                    id: doc.id.clone(),
                    kind: doc.kind,
                    scope: doc.scope,
                    stamp: stamp(&doc.source.content_hash),
                    hash: doc.source.content_hash.clone(),
                    doc_type: doc.fields.doc_type.clone(),
                    tags: doc.fields.tags.clone(),
                    manual: doc.lifecycle.activation == Some(Activation::Manual),
                    eligible_until: doc.lifecycle.stale_after.unwrap_or(i64::MAX),
                    active: doc.lifecycle.status == Status::Active
                        && doc.lifecycle.superseded_by.is_none(),
                    bytes: injected_bytes(doc),
                    chunk_hashes,
                    keyword_phrases,
                },
            );
        }
        Ok(())
    }

    fn build(
        &self,
        key: &str,
        doc: &Document,
        analyzer: &mut tantivy::tokenizer::TextAnalyzer,
    ) -> (TantivyDocument, Vec<String>, Vec<Vec<String>>) {
        let f = &self.fields;
        let parsed = markdown::parse(doc);
        let chunk_hashes: Vec<String> = parsed.chunks.iter().map(|c| c.hash.clone()).collect();
        let mut single_keywords = BTreeSet::new();
        let mut multi_keywords = BTreeSet::<Vec<String>>::new();
        for raw in &doc.fields.keywords {
            let tokens: Vec<String> = analysis::positioned(analyzer, raw)
                .into_iter()
                .map(|(_, t)| t)
                .collect();
            match tokens.len() {
                0 => {}
                1 => {
                    single_keywords.insert(tokens.into_iter().next().unwrap());
                }
                _ => {
                    multi_keywords.insert(tokens);
                }
            }
        }
        let keyword_phrases: Vec<Vec<String>> = multi_keywords.into_iter().collect();

        let mut out = TantivyDocument::default();
        out.add_text(f.key, key);
        out.add_text(f.stamp, stamp(&doc.source.content_hash));
        out.add_text(f.hash, &doc.source.content_hash);
        out.add_text(f.id, &doc.id);
        out.add_text(f.kind, doc.kind.as_str());
        out.add_text(f.scope, doc.scope.as_str());
        out.add_text(
            f.status,
            match doc.lifecycle.status {
                Status::Active => "active",
                _ => "inactive",
            },
        );
        if doc.lifecycle.superseded_by.is_some() {
            out.add_text(f.superseded, "1");
        }
        out.add_text(
            f.activation,
            match doc.lifecycle.activation {
                Some(Activation::Auto) => "auto",
                Some(Activation::Manual) => "manual",
                None => "none",
            },
        );
        out.add_i64(f.stale, doc.lifecycle.stale_after.unwrap_or(i64::MAX));
        out.add_i64(f.bytes, injected_bytes(doc) as i64);
        out.add_text(f.x_id, analysis::normalize(&doc.id));
        out.add_text(f.x_title, analysis::normalize(&doc.fields.title));
        for tag in tag_terms(doc) {
            out.add_text(f.x_tag, tag);
        }
        for tag in &doc.fields.tags {
            out.add_text(f.x_tag_raw, tag);
        }
        out.add_text(f.x_type, &doc.fields.doc_type);
        for ident in &doc.fields.identifiers {
            out.add_text(f.x_ident, analysis::normalize(ident));
        }
        for hash in &chunk_hashes {
            out.add_text(f.chunk_hash, hash);
        }
        if !keyword_phrases.is_empty() {
            let mut joined = String::new();
            for (idx, phrase) in keyword_phrases.iter().enumerate() {
                let raw = phrase.join(" ");
                out.add_text(f.kw_phrase_raw, &raw);
                if idx > 0 {
                    joined.push(' ');
                    joined.push_str(KW_PHRASE_SEP);
                    joined.push(' ');
                }
                joined.push_str(&raw);
            }
            out.add_text(f.kw_phrases, analysis::prepare(&joined));
        }
        let fields = &doc.fields;
        let title = format!("{} {}", fields.title, doc.id);
        let headings = parsed.headings.join(" ");
        let relationships = fields.relationships.join(" ");
        let tags = fields.tags.join(" ");
        let keywords = single_keywords.into_iter().collect::<Vec<_>>().join(" ");
        let identifiers = fields.identifiers.join(" ");
        let description = markdown::positive_description(&fields.description);
        let values = [
            title.as_str(),
            headings.as_str(),
            tags.as_str(),
            keywords.as_str(),
            identifiers.as_str(),
            description,
            fields.doc_type.as_str(),
            relationships.as_str(),
            fields.body.as_str(),
        ];
        for ((field, _), value) in f.text.iter().zip(values) {
            if !value.is_empty() {
                out.add_text(*field, analysis::prepare(value));
            }
        }
        (out, chunk_hashes, keyword_phrases)
    }

    fn filter_clauses(&self, filter: &Filter) -> Vec<(Occur, Box<dyn Query>)> {
        let f = &self.fields;
        let term = |field: Field, value: &str| -> Box<dyn Query> {
            Box::new(BoostQuery::new(
                Box::new(TermQuery::new(
                    Term::from_field_text(field, value),
                    IndexRecordOption::Basic,
                )),
                0.0,
            ))
        };
        let any_of = |field: Field, values: Vec<&str>| -> (Occur, Box<dyn Query>) {
            (
                Occur::Must,
                Box::new(BooleanQuery::new(
                    values
                        .into_iter()
                        .map(|v| (Occur::Should, term(field, v)))
                        .collect(),
                )),
            )
        };
        let mut clauses = Vec::new();
        if !filter.kinds.is_empty() {
            clauses.push(any_of(
                f.kind,
                filter.kinds.iter().map(|k| k.as_str()).collect(),
            ));
        }
        if !filter.scopes.is_empty() {
            clauses.push(any_of(
                f.scope,
                filter.scopes.iter().map(|s| s.as_str()).collect(),
            ));
        }
        for tag in &filter.tags {
            clauses.push((Occur::Must, term(f.x_tag_raw, tag)));
        }
        if !filter.types.is_empty() {
            clauses.push(any_of(
                f.x_type,
                filter.types.iter().map(String::as_str).collect(),
            ));
        }
        if filter.implicit {
            clauses.push((Occur::MustNot, term(f.activation, "manual")));
        }
        if let Some(now) = filter.now {
            clauses.push((Occur::Must, term(f.status, "active")));
            clauses.push((Occur::MustNot, term(f.superseded, "1")));
            clauses.push((
                Occur::Must,
                Box::new(BoostQuery::new(
                    Box::new(RangeQuery::new(
                        Bound::Included(Term::from_field_i64(f.stale, now)),
                        Bound::Unbounded,
                    )),
                    0.0,
                )),
            ));
        }
        clauses
    }

    fn with_filters(&self, main: Box<dyn Query>, filter: &Filter) -> Box<dyn Query> {
        let mut clauses = self.filter_clauses(filter);
        if clauses.is_empty() {
            return main;
        }
        clauses.push((Occur::Must, main));
        Box::new(BooleanQuery::new(clauses))
    }

    fn bm25(
        &self,
        query_terms: &[String],
        keyword_phrases: &[Vec<String>],
        ranking: &Ranking<'_>,
    ) -> Vec<Hit> {
        if (query_terms.is_empty() && keyword_phrases.is_empty()) || ranking.limit == 0 {
            return Vec::new();
        }
        let mut should: Vec<(Occur, Box<dyn Query>)> = Vec::new();
        for (field, boost) in &self.fields.text {
            if !ranking.control.active() {
                return Vec::new();
            }
            for term in query_terms {
                let query = TermQuery::new(
                    Term::from_field_text(*field, term),
                    IndexRecordOption::WithFreqs,
                );
                should.push((
                    Occur::Should,
                    Box::new(BoostQuery::new(Box::new(query), *boost)),
                ));
            }
        }
        for phrase in keyword_phrases {
            let pq = PhraseQuery::new(
                phrase
                    .iter()
                    .map(|t| Term::from_field_text(self.fields.kw_phrases, t))
                    .collect(),
            );
            let boost = 2.0 * (phrase.len() as f32).min(4.0);
            should.push((
                Occur::Should,
                Box::new(BoostQuery::new(Box::new(pq), boost)),
            ));
        }
        let main = self.with_filters(Box::new(BooleanQuery::new(should)), ranking.filter);
        ranking.matches(&*main, false).unwrap_or_default()
    }

    fn phrase_hits(&self, query_terms: &[(usize, String)], ranking: &Ranking<'_>) -> Vec<Hit> {
        if query_terms.len() < 2 || ranking.limit == 0 {
            return Vec::new();
        }
        let phrase = PhraseQuery::new_with_offset(
            query_terms
                .iter()
                .map(|(position, t)| (*position, Term::from_field_text(self.fields.body, t)))
                .collect(),
        );
        let main = self.with_filters(Box::new(phrase), ranking.filter);
        ranking.matches(&*main, false).unwrap_or_default()
    }

    fn exact(&self, normalized: &str, ranking: &Ranking<'_>) -> Vec<(Hit, Reason)> {
        if normalized.is_empty() {
            return Vec::new();
        }
        let f = &self.fields;
        let mut out: Vec<(Hit, Reason)> = Vec::new();
        for (field, reason) in [
            (f.x_id, Reason::ExactId),
            (f.x_title, Reason::ExactTitle),
            (f.x_ident, Reason::ExactIdentifier),
            (f.x_tag, Reason::ExactTag),
        ] {
            if !ranking.control.active() {
                return Vec::new();
            }
            let query = self.with_filters(
                Box::new(TermQuery::new(
                    Term::from_field_text(field, normalized),
                    IndexRecordOption::Basic,
                )),
                ranking.filter,
            );
            for hit in ranking.matches(&*query, true).unwrap_or_default() {
                if !out.iter().any(|(seen, _)| seen.key == hit.key) {
                    out.push((hit, reason));
                }
            }
        }
        out.sort_by(|a, b| {
            reason_rank(a.1)
                .cmp(&reason_rank(b.1))
                .then_with(|| a.0.id.cmp(&b.0.id))
                .then_with(|| a.0.key.cmp(&b.0.key))
        });
        out
    }
}

fn tag_terms(doc: &Document) -> Vec<String> {
    let mut set = BTreeSet::new();
    for tag in &doc.fields.tags {
        set.insert(analysis::normalize(tag));
    }
    set.into_iter().collect()
}

#[derive(Default)]
struct State {
    persistent: Option<Arc<Store>>,
    volatile: Option<Arc<Store>>,
    active_persistent: bool,
}

pub struct Engine {
    directory: Option<PathBuf>,
    state: Mutex<State>,
    sync: Mutex<()>,
    analyzer: Mutex<tantivy::tokenizer::TextAnalyzer>,
}

pub struct Lexical {
    pub exact: Vec<(Hit, Reason)>,
    pub bm25: Vec<Hit>,
    pub terms: Vec<String>,
    pub keyword_phrase_hits: HashSet<String>,
}

impl Engine {
    pub fn open(directory: Option<PathBuf>) -> Self {
        let persistent = directory
            .as_deref()
            .and_then(|path| Store::persistent(path).ok())
            .map(Arc::new);
        Self {
            directory,
            state: Mutex::new(State {
                active_persistent: persistent.is_some(),
                persistent,
                volatile: None,
            }),
            sync: Mutex::new(()),
            analyzer: Mutex::new(analysis::analyzer()),
        }
    }

    fn active(&self) -> Option<Arc<Store>> {
        let state = self.state.lock().ok()?;
        if state.active_persistent {
            state.persistent.clone()
        } else {
            state.volatile.clone()
        }
    }

    pub fn len(&self) -> usize {
        self.active()
            .and_then(|s| s.docs.read().ok().map(|d| d.records.len()))
            .unwrap_or(0)
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn meta(&self, key: &str) -> Option<Meta> {
        self.active()
            .and_then(|s| s.docs.read().ok().and_then(|d| d.records.get(key).cloned()))
    }

    pub(super) fn with_metadata<T: Default>(
        &self,
        f: impl FnOnce(&HashMap<String, Meta>) -> T,
    ) -> T {
        let Some(store) = self.active() else {
            return T::default();
        };
        let Ok(docs) = store.docs.read().map(|docs| Arc::clone(&docs)) else {
            return T::default();
        };
        f(&docs.records)
    }

    pub fn metas(&self) -> Vec<(String, Meta)> {
        self.active()
            .and_then(|s| {
                s.docs.read().ok().map(|d| {
                    d.records
                        .iter()
                        .map(|(k, v)| (k.clone(), v.clone()))
                        .collect()
                })
            })
            .unwrap_or_default()
    }

    pub fn sync(
        &self,
        manifest: &[Entry],
        load: impl FnMut(&Entry) -> Option<Document>,
        extra: impl Fn(&Meta) -> bool,
        deadline: Instant,
    ) -> Result<(Publication, Vec<Document>), Error> {
        self.sync_until(manifest, load, extra, deadline, None)
    }

    pub(super) fn sync_until(
        &self,
        manifest: &[Entry],
        mut load: impl FnMut(&Entry) -> Option<Document>,
        extra: impl Fn(&Meta) -> bool,
        deadline: Instant,
        search: Option<SearchControl<'_>>,
    ) -> Result<(Publication, Vec<Document>), Error> {
        let _serial = match search {
            Some(control) => control.lock(&self.sync).ok_or(Error::Deadline)?,
            None => self
                .sync
                .lock()
                .map_err(|_| Error::Index("poisoned".into()))?,
        };
        let wanted: HashMap<String, &Entry> = manifest.iter().map(|e| (e.key(), e)).collect();
        let persistent = self
            .state
            .lock()
            .map_err(|_| Error::Index("poisoned".into()))?
            .persistent
            .clone();
        let mut repair = None;
        let mut loaded: HashMap<String, Document> = HashMap::new();
        let mut diff = |store: &Store, loaded: &mut HashMap<String, Document>| {
            let docs = store
                .docs
                .read()
                .map(|docs| Arc::clone(&docs))
                .map_err(|_| Error::Index("poisoned".into()))?;
            let docs = &docs.records;
            let mut removed: Vec<String> = docs
                .keys()
                .filter(|key| !wanted.contains_key(*key))
                .cloned()
                .collect();
            let mut upserts = Vec::new();
            for (key, entry) in &wanted {
                if search.is_some_and(|control| !control.active()) {
                    return Err(Error::Deadline);
                }
                let current = docs.get(key).filter(|m| m.stamp == stamp(&entry.hash));
                if current.is_some_and(|meta| !extra(meta)) {
                    continue;
                }
                let current = current.is_some();
                let document = match loaded.get(key) {
                    Some(document) => document.clone(),
                    None => match load(entry) {
                        Some(document)
                            if document.scope == entry.scope
                                && document.kind == entry.kind
                                && document.id == entry.id
                                && document.source.content_hash == entry.hash =>
                        {
                            loaded.insert(key.clone(), document.clone());
                            document
                        }
                        _ => {
                            if !current && docs.contains_key(key) {
                                removed.push(key.clone());
                            }
                            continue;
                        }
                    },
                };
                if !current {
                    upserts.push(document);
                }
            }
            Ok::<_, Error>((removed, upserts))
        };
        if let Some(store) = &persistent {
            let (removed, upserts) = diff(store, &mut loaded)?;
            if removed.is_empty() && upserts.is_empty() {
                self.state
                    .lock()
                    .map_err(|_| Error::Index("poisoned".into()))?
                    .active_persistent = true;
                return Ok((Publication::Unchanged, loaded.into_values().collect()));
            }
            let control = search.unwrap_or_else(|| SearchControl::new(deadline, &|| false));
            match store.apply(&removed, &upserts, Some(control)) {
                Ok(()) => {
                    let mut state = self
                        .state
                        .lock()
                        .map_err(|_| Error::Index("poisoned".into()))?;
                    state.active_persistent = true;
                    state.volatile = None;
                    return Ok((Publication::Committed, loaded.into_values().collect()));
                }
                Err(Error::Deadline) if search.is_some() => return Err(Error::Deadline),
                Err(Error::Busy | Error::Deadline) => {}
                Err(_) => repair = Some(store),
            }
        }
        let existing = self
            .state
            .lock()
            .map_err(|_| Error::Index("poisoned".into()))?
            .volatile
            .clone();
        let store = match existing {
            Some(store) => store,
            None => Arc::new(Store::volatile()?),
        };
        let (removed, upserts) = diff(&store, &mut loaded)?;
        if !removed.is_empty() || !upserts.is_empty() {
            store.apply(&removed, &upserts, search)?;
        }
        let fresh = repair
            .filter(|_| {
                store
                    .docs
                    .read()
                    .is_ok_and(|docs| docs.records.len() == wanted.len())
            })
            .and_then(|old| old.publish_repair(&store, deadline).ok());
        let mut state = self
            .state
            .lock()
            .map_err(|_| Error::Index("poisoned".into()))?;
        let outcome = if let Some(fresh) = fresh {
            state.persistent = Some(Arc::new(fresh));
            state.active_persistent = true;
            state.volatile = None;
            Publication::Committed
        } else {
            state.volatile = Some(store);
            state.active_persistent = false;
            Publication::Volatile
        };
        Ok((outcome, loaded.into_values().collect()))
    }

    pub fn directory(&self) -> Option<&Path> {
        self.directory.as_deref()
    }

    pub fn search(&self, text: &str, filter: &Filter, limit: usize) -> Lexical {
        self.search_filtered(text, filter, limit, None, SearchControl::default())
    }

    pub(super) fn search_filtered(
        &self,
        text: &str,
        filter: &Filter,
        limit: usize,
        permitted: Option<&dyn Fn(&str) -> bool>,
        control: SearchControl<'_>,
    ) -> Lexical {
        let empty = || Lexical {
            exact: Vec::new(),
            bm25: Vec::new(),
            terms: Vec::new(),
            keyword_phrase_hits: HashSet::new(),
        };
        let Some(store) = self.active() else {
            return empty();
        };
        let Some(mut analyzer) = control.lock(&self.analyzer) else {
            return empty();
        };
        let positioned = analysis::positioned(&mut analyzer, text);
        drop(analyzer);
        let mut terms: Vec<String> = Vec::new();
        for (_, term) in &positioned {
            if !control.active() {
                return empty();
            }
            if !terms.contains(term) {
                terms.push(term.clone());
            }
        }
        let ranking = {
            let Ok(catalog) = store.docs.read() else {
                return empty();
            };
            Ranking {
                searcher: store.reader.searcher(),
                catalog: Arc::clone(&catalog),
                control,
                filter,
                permitted,
                limit,
            }
        };
        let (matched_phrases, keyword_phrase_hits) = ranking.matched_keyword_phrases(&positioned);
        let result = Lexical {
            exact: {
                let mut exact = store.exact(&analysis::normalize(text), &ranking);
                for hit in store.phrase_hits(&positioned, &ranking) {
                    if !exact.iter().any(|(seen, _)| seen.key == hit.key) {
                        exact.push((hit, Reason::BodyPhrase));
                    }
                }
                exact
            },
            bm25: store.bm25(&terms, &matched_phrases, &ranking),
            terms,
            keyword_phrase_hits,
        };
        if control.active() { result } else { empty() }
    }
}

impl Store {
    fn matched_terms(&self, key: &str, terms: &[String], control: SearchControl<'_>) -> usize {
        let searcher = self.reader.searcher();
        terms
            .iter()
            .take_while(|_| control.active())
            .filter(|term| {
                let any = BooleanQuery::new(
                    self.fields
                        .text
                        .iter()
                        .map(|(field, _)| {
                            (
                                Occur::Should,
                                Box::new(TermQuery::new(
                                    Term::from_field_text(*field, term),
                                    IndexRecordOption::Basic,
                                )) as Box<dyn Query>,
                            )
                        })
                        .collect(),
                );
                let pinned = BooleanQuery::new(vec![
                    (
                        Occur::Must,
                        Box::new(TermQuery::new(
                            Term::from_field_text(self.fields.key, key),
                            IndexRecordOption::Basic,
                        )) as Box<dyn Query>,
                    ),
                    (Occur::Must, Box::new(any)),
                ]);
                searcher
                    .search(&pinned, &tantivy::collector::Count)
                    .is_ok_and(|n| n > 0)
            })
            .count()
    }
}

impl Engine {
    pub fn matched_terms(&self, key: &str, terms: &[String]) -> usize {
        self.matched_terms_until(key, terms, SearchControl::default())
    }
    pub(super) fn matched_terms_until(
        &self,
        key: &str,
        terms: &[String],
        control: SearchControl<'_>,
    ) -> usize {
        let count = self
            .active()
            .map_or(0, |s| s.matched_terms(key, terms, control));
        if control.active() { count } else { 0 }
    }
}

fn reason_rank(reason: Reason) -> u8 {
    match reason {
        Reason::ExactId => 0,
        Reason::ExactTitle => 1,
        Reason::ExactIdentifier => 2,
        Reason::ExactTag => 3,
        _ => 4,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::resources::recall::document::{Fields as Content, Source};
    use std::time::Duration;

    struct Scratch(PathBuf);

    impl Scratch {
        fn new(name: &str) -> Self {
            let path = std::env::temp_dir()
                .join(format!("cue-recall-audit-{name}-{}", std::process::id()));
            std::fs::create_dir(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            std::fs::remove_dir_all(&self.0).unwrap();
        }
    }

    fn document(id: &str, hash: &str) -> Document {
        Document {
            id: id.into(),
            kind: Kind::Concept,
            scope: Scope::Knowledge,
            source: Source {
                path: format!("{id}.md"),
                revision: hash.into(),
                content_hash: hash.into(),
            },
            fields: Content {
                body: "canary".into(),
                ..Content::default()
            },
            lifecycle: Default::default(),
        }
    }

    fn entry(doc: &Document) -> Entry {
        Entry {
            scope: doc.scope,
            kind: doc.kind,
            id: doc.id.clone(),
            hash: doc.source.content_hash.clone(),
        }
    }

    fn sync(engine: &Engine, docs: &[Document]) {
        let manifest: Vec<_> = docs.iter().map(entry).collect();
        engine
            .sync(
                &manifest,
                |entry| docs.iter().find(|doc| doc.id == entry.id).cloned(),
                |_| false,
                Instant::now() + Duration::from_secs(30),
            )
            .unwrap();
    }

    #[test]
    fn an_unreadable_stored_document_does_not_hide_the_readable_ones() {
        let scratch = Scratch::new("unreadable");
        let path = scratch.0.join("index");
        let docs: Vec<_> = (0..400)
            .map(|index| document(&format!("item-{index}"), &format!("hash-{index}")))
            .collect();
        let engine = Engine::open(Some(path.clone()));
        sync(&engine, &docs);
        drop(engine);
        for file in std::fs::read_dir(&path).unwrap() {
            let file = file.unwrap().path();
            if file
                .extension()
                .is_some_and(|extension| extension == "store")
            {
                let mut bytes = std::fs::read(&file).unwrap();
                bytes[4..64].fill(0xff);
                std::fs::write(&file, bytes).unwrap();
            }
        }

        let reopened = Engine::open(Some(path));

        assert!(!reopened.is_empty() && reopened.len() < docs.len());
    }

    #[test]
    fn audit_regression_reopened_metadata_retains_lifecycle() {
        let scratch = Scratch::new("lifecycle");
        let path = scratch.0.join("index");
        let mut doc = document("obsolete", "one");
        doc.lifecycle.status = Status::Deprecated;
        let engine = Engine::open(Some(path.clone()));
        sync(&engine, &[doc.clone()]);
        assert!(!engine.meta(&entry(&doc).key()).unwrap().active);
        drop(engine);
        let reopened = Engine::open(Some(path));
        assert!(!reopened.meta(&entry(&doc).key()).unwrap().active);
    }

    #[test]
    fn audit_regression_unreadable_changed_content_does_not_resurrect_old_content() {
        let engine = Engine::open(None);
        let old = document("item", "old");
        sync(&engine, std::slice::from_ref(&old));
        let mut changed = entry(&old);
        changed.hash = "new".into();
        engine
            .sync(
                &[changed],
                |_| None,
                |_| false,
                Instant::now() + Duration::from_secs(30),
            )
            .unwrap();
        assert!(
            engine
                .search("canary", &Filter::default(), 10)
                .bm25
                .is_empty()
        );
    }

    #[test]
    fn audit_regression_equal_scores_choose_canonical_id_before_limit() {
        let engine = Engine::open(None);
        let z = document("z", "z");
        let a = document("a", "a");
        sync(&engine, std::slice::from_ref(&z));
        sync(&engine, &[z, a]);
        let hits = engine.search("canary", &Filter::default(), 1).bm25;
        assert_eq!(
            hits.iter().map(|hit| hit.id.as_str()).collect::<Vec<_>>(),
            ["a"]
        );
    }

    #[test]
    fn audit_regression_exact_matches_are_not_capped_at_fifty() {
        let engine = Engine::open(None);
        let docs: Vec<_> = (0..51)
            .map(|n| {
                let mut doc = document(&format!("item-{n:02}"), &format!("hash-{n}"));
                doc.fields.title = "shared title".into();
                doc
            })
            .collect();
        sync(&engine, &docs);
        assert_eq!(
            engine
                .search("shared title", &Filter::default(), 51)
                .exact
                .len(),
            51
        );
    }

    #[test]
    fn audit_recovery_invalid_index_preserves_unrelated_files_and_falls_back() {
        let scratch = Scratch::new("preserve");
        let index = scratch.0.join("index");
        std::fs::create_dir(&index).unwrap();
        std::fs::write(index.join("meta.json"), b"invalid metadata").unwrap();
        std::fs::write(index.join("unrelated"), b"preserve").unwrap();
        let engine = Engine::open(Some(index.clone()));
        sync(&engine, &[document("a", "one")]);
        assert_eq!(std::fs::read(index.join("unrelated")).unwrap(), b"preserve");
        assert_eq!(
            std::fs::read(index.join("meta.json")).unwrap(),
            b"invalid metadata"
        );
        assert_eq!(
            engine.search("canary", &Filter::default(), 10).bm25[0].id,
            "a"
        );
    }

    #[test]
    fn a_replaced_manifest_or_occupied_backup_is_never_overwritten_by_live_repair() {
        let scratch = Scratch::new("interrupted");
        for replaced in [false, true] {
            let path = scratch.0.join(replaced.to_string());
            let engine = Engine::open(Some(path.clone()));
            let source = include_str!("../../../../../docs/okf/cue-recall.md");
            let mut doc = document(
                "cue-recall",
                &crate::resources::memory::format::sha256(source),
            );
            doc.fields.body = source.into();
            sync(&engine, &[doc]);
            let meta = path.join("meta.json");
            let backup = path.join(".meta.json.interrupted");
            let saved = path.join("previous");
            if replaced {
                std::fs::rename(&meta, &saved).unwrap();
            } else {
                std::fs::write(&backup, b"previous interruption").unwrap();
            }
            std::fs::write(&meta, b"unverified").unwrap();
            let (publication, _) = engine
                .sync(
                    &[],
                    |_| None,
                    |_| false,
                    Instant::now() + Duration::from_secs(30),
                )
                .unwrap();
            assert_eq!(publication, Publication::Volatile);
            assert!(engine.is_empty());
            assert_eq!(std::fs::read(meta).unwrap(), b"unverified");
            if replaced {
                assert!(!backup.exists());
                assert!(saved.exists());
            } else {
                assert_eq!(std::fs::read(backup).unwrap(), b"previous interruption");
            }
        }
    }

    #[test]
    fn phrase_postings_obey_visibility_and_survive_a_reopen_or_removal() {
        let scratch = Scratch::new("keyword-scope");
        let path = scratch.0.join("index");
        let source = include_str!("../../../../../docs/okf/harness.md");
        let title = source
            .lines()
            .find_map(|line| line.strip_prefix("title: "))
            .unwrap();
        let mut concept = document("harness", &crate::resources::memory::format::sha256(source));
        concept.fields.body = source.into();
        concept.fields.keywords.push(title.into());
        let engine = Engine::open(Some(path.clone()));
        sync(&engine, std::slice::from_ref(&concept));
        let check = |engine: &Engine| {
            let visible = engine.search(title, &Filter::default(), 1);
            assert_eq!(
                visible.keyword_phrase_hits,
                HashSet::from([entry(&concept).key()])
            );
            let hidden = engine.search(
                title,
                &Filter {
                    seen: HashSet::from([concept.source.content_hash.clone()]),
                    ..Filter::default()
                },
                1,
            );
            assert!(hidden.exact.is_empty() && hidden.bm25.is_empty());
            assert!(
                hidden.keyword_phrase_hits.is_empty(),
                "excluded matches must not supply phrase evidence"
            );
        };
        check(&engine);
        drop(engine);
        let reopened = Engine::open(Some(path));
        check(&reopened);
        sync(&reopened, &[]);
        assert!(
            reopened
                .search(title, &Filter::default(), 1)
                .keyword_phrase_hits
                .is_empty()
        );
    }

    #[test]
    fn audit_scope_equal_scores_order_by_id_across_scopes() {
        let engine = Engine::open(None);
        let mut earlier_id = document("a", "a");
        earlier_id.scope = Scope::Workspace;
        let later_id = document("z", "z");
        sync(&engine, &[later_id, earlier_id]);
        let hits = engine.search("canary", &Filter::default(), 2).bm25;
        assert_eq!(
            hits.iter().map(|hit| hit.id.as_str()).collect::<Vec<_>>(),
            ["a", "z"]
        );
    }

    #[test]
    fn audit_scope_hybrid_equal_scores_order_by_id_across_scopes() {
        use crate::resources::recall::{
            candidate::Query,
            hybrid::{Calibration, Retriever},
        };
        let retriever = Retriever::open(
            None,
            None,
            Calibration {
                bm25_floor: 0.0,
                ..Calibration::default()
            },
        );
        let mut earlier_id = document("a", "a");
        earlier_id.scope = Scope::Workspace;
        sync(retriever.engine(), &[document("z", "z"), earlier_id]);
        let result = retriever.search(&Query {
            text: "canary".into(),
            limit: 2,
            ..Query::default()
        });
        assert_eq!(
            result
                .candidates
                .iter()
                .map(|hit| hit.id.as_str())
                .collect::<Vec<_>>(),
            ["a", "z"]
        );
    }
}
