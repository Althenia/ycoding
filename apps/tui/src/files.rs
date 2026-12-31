use crate::{
    chrome,
    graphics::{Picture, Slice, store::Image},
    session::{App, Modal},
    style::{Attribute, Color, ContentStyle},
    terminal::{self, Frame, Key, Line},
};
use serde_json::{Value, json};
use std::{
    io::{self, Write},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};
use ycoding_client::{Client, Domain, Location, Scope};

const TEXT_LIMIT: u64 = 512 * 1024;
const IMAGE_LIMIT: u64 = 8 * 1024 * 1024;
const SAVE_LIMIT: u64 = 64 * 1024 * 1024;
const CHUNK: u64 = 1024 * 1024;
const PAGE: u64 = 100;
const TASKS: &str = "~/.ycoding/data/tasks/";

static SERIAL: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum Op {
    Call {
        serial: u64,
        operation: &'static str,
        session: Option<String>,
        location: String,
        request: Value,
    },
    Attachment {
        serial: u64,
        session: String,
        digest: String,
    },
    SaveImage {
        serial: u64,
        name: String,
        image: Image,
    },
    /// The task files the messages of a Session name.
    Tasks {
        serial: u64,
        session: String,
    },
    Launch(String),
}

pub(crate) async fn perform(client: &Client, op: Op) -> (u64, io::Result<Domain>) {
    match op {
        Op::Call {
            serial,
            operation,
            session,
            location,
            request,
        } => {
            let scope = session.map_or_else(
                || {
                    Scope::Location(Location {
                        directory: location,
                        workspace_id: None,
                    })
                },
                Scope::Session,
            );
            let result =
                crate::wire::read_domain(client, operation, scope, crate::wire::encode(request))
                    .await;
            (serial, result)
        }
        Op::Attachment {
            serial,
            session,
            digest,
        } => (
            serial,
            crate::attachment::read(client, &session, &digest)
                .await
                .map(Domain::Bytes),
        ),
        Op::SaveImage {
            serial,
            name,
            image,
        } => {
            let result = compio::runtime::spawn_blocking(move || {
                write_copy(&downloads(), &name, image.bytes()).map(|path| {
                    crate::wire::encode(json!(
                        path.file_name().unwrap_or_default().to_string_lossy()
                    ))
                })
            })
            .await
            .map_err(io::Error::from)
            .and_then(|result| result);
            (serial, result)
        }
        Op::Tasks { serial, session } => {
            let mut found = Vec::new();
            let result = crate::whole::read(client, &session, |step| {
                match step {
                    crate::whole::Step::Start(_) => found.clear(),
                    crate::whole::Step::Message(message) => {
                        task_refs(&crate::wire::readable(&message), &session, &mut found);
                    }
                }
                Ok(())
            })
            .await;
            (serial, result.map(|()| crate::wire::encode(json!(found))))
        }
        Op::Launch(path) => (
            0,
            crate::services::browse(&path).map(|()| Domain::Bytes(Vec::new())),
        ),
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum Place {
    Root,
    Workspace(String),
    Artifacts,
    Tasks,
    Task(String),
    Folder { session: String, path: String },
    Results,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct FileRef {
    pub(crate) session: String,
    pub(crate) path: String,
    pub name: String,
    pub(crate) digest: Option<String>,
    pub(crate) generated: Option<Arc<crate::attachment::Generated>>,
}

impl FileRef {
    pub(crate) fn source(&self) -> &str {
        if self.generated.is_some() {
            "Generated image"
        } else if self.digest.is_some() {
            "Attachment"
        } else {
            self.path
                .rsplit_once(['/', '\\'])
                .map_or("Written file", |(dir, _)| dir)
        }
    }
}

#[derive(Clone, Debug)]
enum Target {
    Place(Place),
    File(FileRef),
    Video(String),
    Result { message: String, call: String },
    Prompt,
    More(String),
}

#[derive(Clone, Debug)]
struct Entry {
    name: String,
    meta: String,
    target: Target,
}

#[derive(Debug)]
struct Level {
    place: Place,
    entries: Vec<Entry>,
    selected: usize,
    loading: bool,
    error: Option<String>,
}

#[derive(Clone, Debug)]
struct Meta {
    file: FileRef,
    artifact: Option<String>,
    resolved: Option<String>,
    kind: String,
    mime: String,
    size: Option<u64>,
    revision: Option<String>,
}

#[derive(Debug)]
enum Body {
    Loading,
    Text(String),
    Image(Image),
    Card(String),
    Failed(String),
}

#[derive(Debug)]
struct Viewer {
    meta: Meta,
    body: Body,
    bytes: Option<Vec<u8>>,
    scroll: usize,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Purpose {
    View,
    Save,
    Open,
}

#[derive(Debug)]
enum Pending {
    List {
        append: bool,
    },
    Subagents,
    Child(String),
    Resolve {
        file: FileRef,
        purpose: Purpose,
    },
    Read {
        meta: Meta,
        bytes: Vec<u8>,
        purpose: Purpose,
    },
    Attachment {
        file: FileRef,
        purpose: Purpose,
    },
    App {
        title: String,
        output: String,
    },
    HostOpen,
}

#[derive(Debug)]
pub(crate) struct State {
    stack: Vec<Level>,
    pub(crate) video: Option<crate::video::Viewer>,
    viewer: Option<Viewer>,
    prompt: Option<String>,
    notice: Option<(String, bool)>,
    pending: Option<(u64, Pending)>,
    pub(crate) save_dir: PathBuf,
    interactive: bool,
}

pub(super) fn downloads() -> PathBuf {
    std::env::var_os("HOME")
        .map(|home| PathBuf::from(home).join("Downloads"))
        .filter(|path| path.is_dir())
        .unwrap_or_else(std::env::temp_dir)
}

fn folder(name: &str, meta: &str, place: Place) -> Entry {
    Entry {
        name: name.to_owned(),
        meta: meta.to_owned(),
        target: Target::Place(place),
    }
}

fn level(place: Place) -> Level {
    Level {
        place,
        entries: Vec::new(),
        selected: 0,
        loading: false,
        error: None,
    }
}

pub(crate) fn open(app: &mut App) {
    let mut root = level(Place::Root);
    root.entries = vec![
        folder(
            "Workspace files",
            "tree of the Session directory",
            Place::Workspace(String::new()),
        ),
        folder(
            "Conversation artifacts",
            "attachments and written files",
            Place::Artifacts,
        ),
        folder("Task folders", "this Session and child tasks", Place::Tasks),
        folder("App results", "completed tool results", Place::Results),
        Entry {
            name: "Open a path…".into(),
            meta: "any file or folder you choose".into(),
            target: Target::Prompt,
        },
    ];
    app.modal = Modal::Files(Box::new(State {
        stack: vec![root],
        video: None,
        viewer: None,
        prompt: None,
        notice: None,
        pending: None,
        save_dir: downloads(),
        interactive: false,
    }));
}

pub(crate) fn video(app: &App) -> Option<&crate::video::Viewer> {
    let Modal::Files(state) = &app.modal else {
        return None;
    };
    state.video.as_ref()
}

pub(crate) fn video_mut(app: &mut App) -> Option<&mut crate::video::Viewer> {
    let Modal::Files(state) = &mut app.modal else {
        return None;
    };
    state.video.as_mut()
}

pub(crate) fn open_video(app: &mut App, id: &str) {
    if let Some(video) = crate::video::Viewer::open(app, id) {
        open(app);
        if let Modal::Files(state) = &mut app.modal {
            state.video = Some(video);
        }
    } else {
        app.status("Video unavailable in this Session", true);
    }
}

pub(crate) fn close_video(app: &mut App) {
    if let Modal::Files(state) = &mut app.modal {
        state.video = None;
        if state.stack.len() == 1 {
            app.modal = Modal::None;
        }
    }
}

pub(crate) fn open_path(app: &mut App, path: &str) -> Option<Op> {
    let file = FileRef {
        session: session_id(app),
        name: base_name(path),
        path: path.to_owned(),
        digest: None,
        generated: None,
    };
    open_file(app, file)
}

pub(crate) fn open_document(app: &mut App, file: &FileRef) -> Option<Op> {
    if app.id.as_ref() != Some(&file.session) || !documents(app).contains(file) {
        app.status("That document is no longer in this Session", true);
        return None;
    }
    if let Some(image) = &file.generated {
        crate::image_view::open(app, crate::pictures::Source::Generated(Arc::clone(image)));
        return None;
    }
    open_file(app, file.clone())
}

fn open_file(app: &mut App, file: FileRef) -> Option<Op> {
    open(app);
    let Modal::Files(mut state) = std::mem::take(&mut app.modal) else {
        unreachable!()
    };
    let op = state.resolve(app, file, Purpose::View);
    app.modal = Modal::Files(state);
    op
}

fn text(value: &Value, key: &str) -> Option<String> {
    value[key].as_str().map(str::to_owned)
}

pub(crate) fn size_label(size: Option<u64>) -> String {
    match size {
        None => "size unknown".into(),
        Some(size) if size < 1024 => format!("{size} B"),
        Some(size) if size < 1024 * 1024 => format!("{:.1} KiB", size as f64 / 1024.0),
        Some(size) => format!("{:.1} MiB", size as f64 / 1_048_576.0),
    }
}

fn base_name(path: &str) -> String {
    path.trim_end_matches(['/', '\\'])
        .rsplit(['/', '\\'])
        .next()
        .filter(|name| !name.is_empty())
        .unwrap_or(path)
        .to_owned()
}

fn session_id(app: &App) -> String {
    app.id.clone().unwrap_or_default()
}

fn strings<'a>(value: &'a Value, out: &mut Vec<&'a str>) {
    match value {
        Value::String(text) => out.push(text),
        Value::Array(values) => values.iter().for_each(|value| strings(value, out)),
        Value::Object(_)
            if value["type"] == "tool"
                && (crate::attachment::image_tool(value) || crate::video::tool(value)) => {}
        Value::Object(values) => values.values().for_each(|value| strings(value, out)),
        _ => {}
    }
}

fn task_refs(message: &Value, owner: &str, found: &mut Vec<String>) {
    let needle = format!("/.ycoding/data/tasks/{owner}/");
    let mut all = Vec::new();
    strings(message, &mut all);
    for value in all {
        for (at, _) in value.match_indices(&needle) {
            let rest = &value[at + needle.len()..];
            let end = rest
                .find(|ch: char| ch.is_whitespace() || "\"'`)]>,:;*?|".contains(ch))
                .unwrap_or(rest.len());
            let path = rest[..end].trim_end_matches(['.', '/']);
            if !path.is_empty()
                && !path.split('/').any(|part| part == "..")
                && !found.iter().any(|item| item == path)
            {
                found.push(path.to_owned());
            }
        }
    }
}

fn task_entries<'a>(refs: impl Iterator<Item = &'a str>, owner: &str) -> Vec<Entry> {
    let mut entries: Vec<Entry> = Vec::new();
    for path in refs {
        let (first, deeper) = path
            .split_once('/')
            .map_or((path, false), |(first, _)| (first, true));
        if entries.iter().any(|entry| entry.name == first) {
            continue;
        }
        let full = format!("{TASKS}{owner}/{first}");
        let target = if deeper {
            Target::Place(Place::Folder {
                session: owner.to_owned(),
                path: full,
            })
        } else {
            Target::File(FileRef {
                session: owner.to_owned(),
                path: full,
                name: first.to_owned(),
                digest: None,
                generated: None,
            })
        };
        entries.push(Entry {
            name: first.to_owned(),
            meta: if deeper {
                "folder".into()
            } else {
                String::new()
            },
            target,
        });
    }
    entries
}

fn parts(messages: &[Value]) -> impl Iterator<Item = (&Value, &Value)> {
    messages.iter().flat_map(|message| {
        message["content"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|part| part["type"] == "tool")
            .map(move |part| (message, part))
    })
}

pub(crate) fn documents(app: &App) -> Vec<FileRef> {
    let mut files = linked(&session_id(app), &app.transcript.messages);
    if let Some(session) = app.image_session() {
        for message in &app.transcript.messages {
            files.extend(
                crate::attachment::generated(session, message).map(|image| FileRef {
                    session: session.into(),
                    name: image.name.clone(),
                    path: image.name.clone(),
                    digest: Some(image.digest.clone()),
                    generated: Some(Arc::new(image)),
                }),
            );
        }
    }
    files
}

pub(crate) fn linked(session: &str, messages: &[Value]) -> Vec<FileRef> {
    let mut entries = crate::attachment::list(messages)
        .into_iter()
        .map(|(name, digest)| FileRef {
            session: session.to_owned(),
            path: name.clone(),
            name,
            digest: Some(digest),
            generated: None,
        })
        .collect::<Vec<_>>();
    let mut paths = std::collections::BTreeSet::new();
    for (_, part) in parts(messages) {
        if !matches!(
            part["name"].as_str(),
            Some("write" | "edit" | "patch" | "apply_patch")
        ) || part["state"]["status"] != "completed"
        {
            continue;
        }
        let input = &part["state"]["input"];
        let Some(path) = input["path"]
            .as_str()
            .or_else(|| input["filePath"].as_str())
            .filter(|path| !path.trim().is_empty() && paths.insert(*path))
        else {
            continue;
        };
        entries.push(FileRef {
            session: session.to_owned(),
            name: base_name(path),
            path: path.to_owned(),
            digest: None,
            generated: None,
        });
    }
    entries
}

fn artifact_entries(app: &App) -> Vec<Entry> {
    documents(app)
        .into_iter()
        .map(|file| Entry {
            name: file.name.clone(),
            meta: if file.generated.is_some() {
                "generated image"
            } else if file.digest.is_some() {
                "attachment"
            } else {
                "written by this Session"
            }
            .into(),
            target: Target::File(file),
        })
        .chain(
            crate::video::entries(app)
                .into_iter()
                .map(|(id, name, meta)| Entry {
                    name,
                    meta,
                    target: Target::Video(id),
                }),
        )
        .collect()
}

fn output(part: &Value) -> String {
    part["state"]["content"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|block| block["text"].as_str())
        .collect::<Vec<_>>()
        .join("\n")
}

fn result_entries(app: &App) -> Vec<Entry> {
    let mut entries: Vec<Entry> = parts(&app.transcript.messages)
        .filter(|(_, part)| {
            part["state"]["status"] == "completed"
                && !crate::attachment::image_tool(part)
                && !crate::video::tool(part)
        })
        .filter_map(|(message, part)| {
            Some(Entry {
                name: text(part, "name")?,
                meta: "completed".into(),
                target: Target::Result {
                    message: text(message, "id")?,
                    call: text(part, "id")?,
                },
            })
        })
        .collect();
    entries.reverse();
    entries
}

impl State {
    pub(crate) fn destination(&self) -> &'static str {
        match &self.viewer {
            Some(viewer) if matches!(viewer.body, Body::Image(_)) => "image",
            Some(_) => "artifact",
            None if self
                .stack
                .last()
                .is_some_and(|level| level.place == Place::Artifacts) =>
            {
                "artifacts"
            }
            None => "files",
        }
    }

    fn level(&mut self) -> &mut Level {
        self.stack.last_mut().expect("the root level stays")
    }

    fn issue(
        &mut self,
        app: &App,
        operation: &'static str,
        session: Option<String>,
        request: Value,
        pending: Pending,
    ) -> Option<Op> {
        if !app.online {
            self.fail(pending, "Not connected. Press r once reconnected.".into());
            return None;
        }
        let serial = SERIAL.fetch_add(1, Ordering::Relaxed) + 1;
        self.pending = Some((serial, pending));
        Some(Op::Call {
            serial,
            operation,
            session,
            location: app.session_directory().to_owned(),
            request,
        })
    }

    fn fail(&mut self, pending: Pending, message: String) {
        match pending {
            Pending::List { .. } | Pending::Subagents | Pending::Child(_) => {
                let level = self.level();
                level.loading = false;
                level.error = Some(message);
            }
            Pending::Resolve {
                purpose: Purpose::View,
                file,
            }
            | Pending::Attachment {
                purpose: Purpose::View,
                file,
            } => {
                self.viewer = Some(Viewer {
                    meta: Meta::unknown(file),
                    body: Body::Failed(message),
                    bytes: None,
                    scroll: 0,
                });
            }
            Pending::Read {
                meta,
                purpose: Purpose::View,
                ..
            } => {
                self.viewer = Some(Viewer {
                    meta,
                    body: Body::Failed(message),
                    bytes: None,
                    scroll: 0,
                });
            }
            Pending::App { title, output } => {
                self.show_app(
                    title,
                    output,
                    format!("App view unavailable: {message}"),
                    None,
                );
            }
            Pending::Resolve { .. }
            | Pending::Attachment { .. }
            | Pending::Read { .. }
            | Pending::HostOpen => self.notice = Some((message, true)),
        }
    }

    fn show_app(&mut self, title: String, output: String, status: String, data: Option<&Value>) {
        let mut body = format!(
            "{status}\n\nTool output\n{}",
            if output.is_empty() {
                "No text output"
            } else {
                &output
            }
        );
        if let Some(data) = data {
            for (label, key) in [("Input", "input"), ("Result", "output")] {
                if let Some(value) = data.get(key) {
                    body.push_str(&format!("\n\n{label}\n{value}"));
                }
            }
        }
        self.viewer = Some(Viewer {
            meta: Meta {
                kind: "app result".into(),
                ..Meta::unknown(FileRef {
                    session: String::new(),
                    path: title.clone(),
                    name: title,
                    digest: None,
                    generated: None,
                })
            },
            body: Body::Text(body),
            bytes: None,
            scroll: 0,
        });
    }

    fn load(&mut self, app: &App) -> Option<Op> {
        let place = self.level().place.clone();
        let level = self.level();
        level.error = None;
        level.loading = false;
        let session = session_id(app);
        match place {
            Place::Root => None,
            Place::Artifacts => {
                level.entries = artifact_entries(app);
                None
            }
            Place::Results => {
                level.entries = result_entries(app);
                None
            }
            Place::Task(owner) => {
                level.loading = true;
                if !app.online {
                    self.fail(
                        Pending::Child(owner),
                        "Not connected. Press r once reconnected.".into(),
                    );
                    return None;
                }
                let serial = SERIAL.fetch_add(1, Ordering::Relaxed) + 1;
                self.pending = Some((serial, Pending::Child(owner.clone())));
                Some(Op::Tasks {
                    serial,
                    session: owner,
                })
            }
            Place::Tasks => {
                level.loading = true;
                level.entries = vec![folder(
                    "This Session",
                    "task folder",
                    Place::Folder {
                        session: session.clone(),
                        path: format!("{TASKS}{session}"),
                    },
                )];
                self.issue(
                    app,
                    "session.subagent.list",
                    Some(session.clone()),
                    crate::composer::tasks_request(&session, None),
                    Pending::Subagents,
                )
            }
            Place::Workspace(directory) => {
                level.loading = true;
                let mut query = json!({"location":{"directory":app.session_directory()}});
                if !directory.is_empty() {
                    query["path"] = json!(directory);
                }
                self.issue(
                    app,
                    "fs.list",
                    None,
                    json!({"query":query}),
                    Pending::List { append: false },
                )
            }
            Place::Folder { session, path } => {
                level.loading = true;
                self.issue(
                    app,
                    "session.artifact.list",
                    Some(session.clone()),
                    json!({"params":{"sessionID":session,"path":path,"limit":PAGE}}),
                    Pending::List { append: false },
                )
            }
        }
    }

    fn enter(&mut self, app: &App, place: Place) -> Option<Op> {
        self.notice = None;
        self.stack.push(level(place));
        self.load(app)
    }

    fn resolve(&mut self, app: &App, file: FileRef, purpose: Purpose) -> Option<Op> {
        self.notice = None;
        if file
            .generated
            .as_ref()
            .is_some_and(|image| !image.current(app))
        {
            self.notice = Some((
                "This image is no longer available in this Session".into(),
                true,
            ));
            return None;
        }
        if purpose == Purpose::View {
            self.viewer = Some(Viewer {
                meta: Meta::unknown(file.clone()),
                body: Body::Loading,
                bytes: None,
                scroll: 0,
            });
        }
        if let Some(digest) = file.digest.clone() {
            if !app.online {
                self.fail(
                    Pending::Attachment { file, purpose },
                    "Not connected. Press r once reconnected.".into(),
                );
                return None;
            }
            let serial = SERIAL.fetch_add(1, Ordering::Relaxed) + 1;
            let session = file.session.clone();
            self.pending = Some((serial, Pending::Attachment { file, purpose }));
            return Some(Op::Attachment {
                serial,
                session,
                digest,
            });
        }
        let request = json!({"params":{"sessionID":file.session,"path":file.path}});
        let session = Some(file.session.clone());
        self.issue(
            app,
            "session.artifact.resolve",
            session,
            request,
            Pending::Resolve { file, purpose },
        )
    }

    fn read(&mut self, app: &App, meta: Meta, bytes: Vec<u8>, purpose: Purpose) -> Option<Op> {
        let length = meta
            .size
            .unwrap_or(0)
            .saturating_sub(bytes.len() as u64)
            .min(CHUNK);
        let mut params = json!({
            "sessionID": meta.file.session,
            "path": meta.file.path,
            "offset": bytes.len(),
            "length": length,
        });
        if let Some(artifact) = &meta.artifact {
            params["artifactID"] = json!(artifact);
        }
        if let Some(revision) = &meta.revision {
            params["expectedRevision"] = json!(revision);
        }
        let session = Some(meta.file.session.clone());
        self.issue(
            app,
            "session.artifact.read",
            session,
            json!({"params":params}),
            Pending::Read {
                meta,
                bytes,
                purpose,
            },
        )
    }

    fn resolved(&mut self, app: &App, meta: Meta, purpose: Purpose) -> Option<Op> {
        if meta.kind == "directory" {
            self.viewer = None;
            return self.enter(
                app,
                Place::Folder {
                    session: meta.file.session,
                    path: meta.file.path,
                },
            );
        }
        let size = meta.size.unwrap_or(0);
        if purpose == Purpose::Save {
            if size > SAVE_LIMIT {
                self.notice = Some((
                    format!(
                        "Not saved: {} is larger than the 64 MiB copy limit",
                        size_label(meta.size)
                    ),
                    true,
                ));
                return None;
            }
            if size == 0 {
                self.save(&meta.file.name, &[]);
                return None;
            }
            return self.read(app, meta, Vec::new(), purpose);
        }
        let image = meta.kind == "image";
        let unrendered = matches!(
            meta.kind.as_str(),
            "report" | "video" | "audio" | "pdf" | "archive" | "trace"
        );
        let card = if meta.kind == "expired" || meta.kind == "generating" {
            Some(format!("The artifact is {}", meta.kind))
        } else if unrendered {
            Some("Not shown in the terminal. Press o to open the original.".into())
        } else if image && size > IMAGE_LIMIT {
            Some("Image is larger than 8 MiB. Press o to open the original.".into())
        } else if !image && size > TEXT_LIMIT {
            Some("File is larger than 512 KiB. Press o to open or s to save a copy.".into())
        } else {
            None
        };
        if card.is_none() && size > 0 {
            return self.read(app, meta, Vec::new(), purpose);
        }
        self.viewer = Some(Viewer {
            body: card.map_or_else(|| Body::Text(String::new()), Body::Card),
            meta,
            bytes: None,
            scroll: 0,
        });
        None
    }

    fn show(&mut self, app: &App, meta: Meta, bytes: Vec<u8>) {
        let image = Image::new(Arc::from(bytes.clone()));
        let body = if app.pictures.info(&image).is_some() {
            Body::Image(image)
        } else if meta.kind == "image" {
            Body::Card("This image format cannot be shown. Press o to open the original.".into())
        } else if bytes.len() as u64 > TEXT_LIMIT {
            Body::Card("File is larger than 512 KiB. Press o to open or s to save a copy.".into())
        } else {
            match String::from_utf8(bytes.clone()) {
                Ok(text) if !text.contains('\0') => Body::Text(text),
                _ => Body::Card("Binary file. Press o to open or s to save a copy.".into()),
            }
        };
        self.viewer = Some(Viewer {
            meta,
            body,
            bytes: Some(bytes),
            scroll: 0,
        });
    }

    fn save(&mut self, name: &str, bytes: &[u8]) {
        self.notice = Some(match write_copy(&self.save_dir, name, bytes) {
            Ok(path) => (
                format!(
                    "Saved a copy to {}",
                    terminal::safe(&path.to_string_lossy())
                ),
                false,
            ),
            Err(error) => (format!("Could not save a copy: {error}"), true),
        });
    }

    fn settle(&mut self, app: &App, pending: Pending, result: io::Result<Domain>) -> Option<Op> {
        let value = match result {
            Ok(value) => value,
            Err(error) => {
                let message = match &pending {
                    Pending::Attachment { file, .. } if file.generated.is_some() => {
                        "Could not read the original image".into()
                    }
                    _ => error.to_string(),
                };
                self.fail(pending, message);
                return None;
            }
        };
        if let Pending::Attachment { file, purpose } = pending {
            let Domain::Bytes(bytes) = value else {
                self.notice = Some(("Invalid attachment response".into(), true));
                return None;
            };
            if let Some(original) = &file.generated
                && (!original.current(app)
                    || !original.matches(app, &Image::new(Arc::from(bytes.as_slice()))))
            {
                self.fail(
                    Pending::Attachment { file, purpose },
                    "The original image changed. Choose it again.".into(),
                );
                return None;
            }
            let meta = Meta {
                size: Some(bytes.len() as u64),
                kind: "attachment".into(),
                mime: file
                    .generated
                    .as_ref()
                    .map_or("unknown", |image| image.mime())
                    .into(),
                ..Meta::unknown(file)
            };
            match purpose {
                Purpose::View => self.show(app, meta, bytes),
                Purpose::Save => self.save(&meta.file.name, &bytes),
                Purpose::Open => {
                    let directory =
                        std::env::temp_dir().join(format!("ycoding-open-{}", std::process::id()));
                    return match std::fs::create_dir_all(&directory)
                        .and_then(|()| write_copy(&directory, &meta.file.name, &bytes))
                    {
                        Ok(path) => Some(Op::Launch(path.to_string_lossy().into_owned())),
                        Err(error) => {
                            self.notice = Some((format!("Could not open: {error}"), true));
                            None
                        }
                    };
                }
            }
            return None;
        }
        if let Pending::Read {
            meta,
            mut bytes,
            purpose,
        } = pending
        {
            let Some(data) = bytes_field(value) else {
                self.notice = Some(("Invalid file response".into(), true));
                return None;
            };
            let empty = data.is_empty();
            bytes.extend(data);
            if (bytes.len() as u64) < meta.size.unwrap_or(0) {
                if empty {
                    self.fail(
                        Pending::Read {
                            meta,
                            bytes,
                            purpose,
                        },
                        "The file ended early. Press r to read it again.".into(),
                    );
                    return None;
                }
                return self.read(app, meta, bytes, purpose);
            }
            match purpose {
                Purpose::Save => self.save(&meta.file.name, &bytes),
                Purpose::View | Purpose::Open => self.show(app, meta, bytes),
            }
            return None;
        }
        let value = match crate::wire::decode(value) {
            Ok(value) => value,
            Err(error) => {
                self.fail(pending, error.to_string());
                return None;
            }
        };
        match pending {
            Pending::List { append } => {
                let level = self.level();
                level.loading = false;
                if !append {
                    level.entries.clear();
                }
                level
                    .entries
                    .retain(|entry| !matches!(entry.target, Target::More(_)));
                match level.place.clone() {
                    Place::Workspace(_) => {
                        let mut entries: Vec<Entry> = value["data"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter_map(|item| {
                                let path = text(item, "path")?;
                                let path = path.trim_end_matches('/').to_owned();
                                let name = base_name(&path);
                                Some(if item["type"] == "directory" {
                                    folder(&name, "folder", Place::Workspace(path))
                                } else {
                                    Entry {
                                        name: name.clone(),
                                        meta: file_type(&name).to_owned(),
                                        target: Target::File(FileRef {
                                            session: session_id(app),
                                            path,
                                            name,
                                            digest: None,
                                            generated: None,
                                        }),
                                    }
                                })
                            })
                            .collect();
                        entries.sort_by_key(|entry| {
                            (entry.meta != "folder", entry.name.to_lowercase())
                        });
                        level.entries = entries;
                    }
                    Place::Folder { session, path } => {
                        for item in value["items"].as_array().into_iter().flatten() {
                            let Some(name) = text(item, "name") else {
                                continue;
                            };
                            let child = format!("{}/{name}", path.trim_end_matches('/'));
                            level.entries.push(if item["kind"] == "directory" {
                                folder(
                                    &name,
                                    "folder",
                                    Place::Folder {
                                        session: session.clone(),
                                        path: child,
                                    },
                                )
                            } else {
                                Entry {
                                    meta: format!(
                                        "{} · {}",
                                        file_type(&name),
                                        size_label(item["size"].as_u64())
                                    ),
                                    target: Target::File(FileRef {
                                        session: session.clone(),
                                        path: child,
                                        name: name.clone(),
                                        digest: None,
                                        generated: None,
                                    }),
                                    name,
                                }
                            });
                        }
                        if let Some(cursor) = text(&value, "nextCursor") {
                            level.entries.push(Entry {
                                name: "Load more…".into(),
                                meta: String::new(),
                                target: Target::More(cursor),
                            });
                        }
                    }
                    _ => {}
                }
                level.selected = level.selected.min(level.entries.len().saturating_sub(1));
                None
            }
            Pending::Subagents => {
                let level = self.level();
                level.loading = false;
                for task in value["data"]["data"].as_array().into_iter().flatten() {
                    let Some(child) = text(task, "sessionID") else {
                        continue;
                    };
                    let title = text(task, "description")
                        .or_else(|| text(task, "title"))
                        .unwrap_or_else(|| child.clone());
                    level
                        .entries
                        .push(folder(&title, "child task folder", Place::Task(child)));
                }
                None
            }
            Pending::Child(owner) => {
                let level = self.level();
                level.loading = false;
                level.entries = task_entries(
                    value
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_str),
                    &owner,
                );
                None
            }
            Pending::Resolve { file, purpose } => {
                let meta = Meta {
                    artifact: text(&value, "artifactID"),
                    resolved: text(&value, "resolvedPath"),
                    kind: text(&value, "kind").unwrap_or_else(|| "unknown".into()),
                    mime: text(&value, "mime").unwrap_or_else(|| "unknown".into()),
                    size: value["size"].as_u64(),
                    revision: text(&value, "revision"),
                    file,
                };
                self.resolved(app, meta, purpose)
            }
            Pending::App { title, output } => {
                let data = &value["data"];
                let uri = text(data, "resourceUri");
                let status = match &uri {
                    Some(uri) => format!(
                        "MCP app {uri}\nTool {}\nIts page is not run in the terminal.",
                        text(data, "tool").unwrap_or_else(|| "unknown".into()),
                    ),
                    None => "This tool result has no app view.".into(),
                };
                self.show_app(title, output, status, uri.map(|_| data));
                None
            }
            Pending::HostOpen => {
                self.notice = Some(("Opened on the Session machine".into(), false));
                None
            }
            Pending::Attachment { .. } | Pending::Read { .. } => None,
        }
    }

    fn selected(&self) -> Option<&Entry> {
        let level = self.stack.last()?;
        level.entries.get(level.selected)
    }

    fn file(&self) -> Option<FileRef> {
        if let Some(viewer) = &self.viewer {
            return (viewer.meta.kind != "app result").then(|| viewer.meta.file.clone());
        }
        match &self.selected()?.target {
            Target::File(file) => Some(file.clone()),
            _ => None,
        }
    }

    fn local_path(&self, app: &App, path: &str) -> String {
        let resolved = self
            .viewer
            .as_ref()
            .and_then(|viewer| viewer.meta.resolved.clone());
        if let Some(resolved) = resolved {
            return resolved;
        }
        if let Some(rest) = path.strip_prefix("~/")
            && let Some(home) = std::env::var_os("HOME")
        {
            return Path::new(&home).join(rest).to_string_lossy().into_owned();
        }
        crate::services::resolve_file_path(path, Path::new(app.session_directory()))
            .to_string_lossy()
            .into_owned()
    }

    fn open_original(&mut self, app: &App) -> Option<Op> {
        if self.viewer.is_none()
            && let Some(Target::Place(place)) = self.selected().map(|entry| entry.target.clone())
        {
            let path = match place {
                Place::Workspace(path) | Place::Folder { path, .. } => path,
                _ => return None,
            };
            return self.launch(app, &path);
        }
        let file = self.file()?;
        if app.remote_runtime() {
            let html = [".html", ".htm"]
                .iter()
                .any(|suffix| file.path.to_ascii_lowercase().ends_with(suffix));
            if html && file.digest.is_none() {
                let request = json!({"params":{"sessionID":file.session,"path":file.path}});
                return self.issue(
                    app,
                    "session.file.open",
                    Some(file.session.clone()),
                    request,
                    Pending::HostOpen,
                );
            }
            if file.digest.is_none() {
                self.notice = Some((
                    "The file is on the runtime machine. Press s to save a copy here.".into(),
                    true,
                ));
                return None;
            }
        }
        if file.digest.is_some() {
            return self.resolve(app, file, Purpose::Open);
        }
        let path = self.local_path(app, &file.path);
        self.notice = Some((format!("Opening {}", terminal::safe(&path)), false));
        Some(Op::Launch(path))
    }

    fn launch(&mut self, app: &App, path: &str) -> Option<Op> {
        if app.remote_runtime() {
            self.notice = Some((
                "The folder is on the runtime machine and cannot be opened from here.".into(),
                true,
            ));
            return None;
        }
        let path = self.local_path(app, path);
        self.notice = Some((format!("Opening {}", terminal::safe(&path)), false));
        Some(Op::Launch(path))
    }

    fn open_folder(&mut self, app: &App) -> Option<Op> {
        let Some(file) = self.file() else {
            let place = self.stack.last()?.place.clone();
            return match place {
                Place::Workspace(path) => {
                    let path = if path.is_empty() {
                        app.session_directory().to_owned()
                    } else {
                        path
                    };
                    self.launch(app, &path)
                }
                Place::Folder { path, .. } => self.launch(app, &path),
                _ => None,
            };
        };
        if file.digest.is_some() {
            self.notice = Some(("An attachment has no containing folder".into(), true));
            return None;
        }
        let path = self.local_path(app, &file.path);
        let parent = Path::new(&path)
            .parent()
            .map(|parent| parent.to_string_lossy().into_owned())
            .unwrap_or(path);
        if app.remote_runtime() {
            return self.launch(app, &parent);
        }
        self.notice = Some((format!("Opening {}", terminal::safe(&parent)), false));
        Some(Op::Launch(parent))
    }

    fn copy(&mut self, app: &App) -> Option<Op> {
        if matches!(
            self.pending,
            Some((
                _,
                Pending::Attachment {
                    purpose: Purpose::Save,
                    ..
                }
            ))
        ) {
            return None;
        }
        let file = self.file()?;
        if file
            .generated
            .as_ref()
            .is_some_and(|image| !image.current(app))
        {
            self.notice = Some((
                "This image is no longer available in this Session".into(),
                true,
            ));
            return None;
        }
        if let Some(viewer) = &self.viewer
            && let Some(bytes) = viewer.bytes.clone()
        {
            self.save(&file.name, &bytes);
            return None;
        }
        self.notice = Some(("Saving a copy…".into(), false));
        let notice = self.notice.clone();
        let op = self.resolve(app, file, Purpose::Save);
        if op.is_some() {
            self.notice = notice;
        }
        op
    }

    fn activate(&mut self, app: &App) -> Option<Op> {
        match self.selected()?.target.clone() {
            Target::Place(place) => self.enter(app, place),
            Target::File(file) => self.resolve(app, file, Purpose::View),
            Target::Video(id) => {
                self.video = crate::video::Viewer::open(app, &id);
                if self.video.is_none() {
                    self.notice = Some(("Video unavailable in this Session".into(), true));
                }
                None
            }
            Target::Prompt => {
                self.prompt = Some(String::new());
                None
            }
            Target::More(cursor) => {
                let Place::Folder { session, path } = self.level().place.clone() else {
                    return None;
                };
                self.issue(
                    app,
                    "session.artifact.list",
                    Some(session.clone()),
                    json!({"params":{"sessionID":session,"path":path,"limit":PAGE,"cursor":cursor}}),
                    Pending::List { append: true },
                )
            }
            Target::Result { message, call } => {
                let (title, result) = parts(&app.transcript.messages)
                    .find(|(found, part)| {
                        found["id"] == message.as_str() && part["id"] == call.as_str()
                    })
                    .map(|(_, part)| (text(part, "name").unwrap_or_default(), output(part)))?;
                let session = session_id(app);
                let pending = Pending::App {
                    title,
                    output: result,
                };
                self.issue(
                    app,
                    "mcp.app.view",
                    Some(session.clone()),
                    json!({"params":{"sessionID":session},"query":{"messageID":message,"callID":call}}),
                    pending,
                )
            }
        }
    }

    fn back(&mut self) -> bool {
        self.notice = None;
        self.pending = None;
        if self.prompt.take().is_some() || self.viewer.take().is_some() {
            return true;
        }
        if self.stack.len() > 1 {
            self.stack.pop();
            return true;
        }
        false
    }

    fn scroll(&mut self, delta: isize, (width, height): (usize, usize)) {
        if let Some(viewer) = &mut self.viewer {
            let limit = match &viewer.body {
                Body::Text(text) => wrapped(text, width)
                    .len()
                    .saturating_sub(height.saturating_sub(5)),
                _ => 0,
            };
            viewer.scroll = viewer.scroll.saturating_add_signed(delta).min(limit);
            return;
        }
        let level = self.level();
        level.selected = level
            .selected
            .saturating_add_signed(delta)
            .min(level.entries.len().saturating_sub(1));
    }

    fn handle(&mut self, app: &App, key: Key, size: (usize, usize)) -> (bool, Option<Op>) {
        let key = match key {
            Key::Repeat(key) if matches!(*key, Key::Char('s' | 'o')) && self.prompt.is_none() => {
                return (true, None);
            }
            Key::Repeat(key) if *key != Key::Enter => *key,
            key => key,
        };
        let page = size.1.saturating_sub(5).max(1) as isize;
        if let Some(prompt) = &mut self.prompt {
            match key {
                Key::Escape => self.prompt = None,
                Key::Backspace => {
                    prompt.pop();
                }
                Key::Char(letter) => prompt.push(letter),
                Key::Paste(text) => prompt.extend(text.chars().filter(|ch| !ch.is_control())),
                Key::Enter => {
                    let path = prompt.trim().to_owned();
                    if path.is_empty() {
                        return (true, None);
                    }
                    self.prompt = None;
                    let file = FileRef {
                        session: session_id(app),
                        name: base_name(&path),
                        path,
                        digest: None,
                        generated: None,
                    };
                    return (true, self.resolve(app, file, Purpose::View));
                }
                _ => {}
            }
            return (true, None);
        }
        let op = match key {
            Key::Escape | Key::Backspace | Key::Left => return (self.back(), None),
            Key::Up => {
                self.scroll(-1, size);
                None
            }
            Key::Down => {
                self.scroll(1, size);
                None
            }
            Key::Wheel { up, .. } => {
                self.scroll(if up { -3 } else { 3 }, size);
                None
            }
            Key::PageUp => {
                self.scroll(-page, size);
                None
            }
            Key::PageDown => {
                self.scroll(page, size);
                None
            }
            Key::Home => {
                self.scroll(isize::MIN, size);
                None
            }
            Key::End => {
                self.scroll(isize::MAX, size);
                None
            }
            Key::Enter | Key::Right if self.viewer.is_none() => self.activate(app),
            Key::Tab
                if self
                    .viewer
                    .as_ref()
                    .is_some_and(|viewer| viewer.meta.kind == "app result") =>
            {
                self.interactive = !self.interactive;
                None
            }
            Key::Char('o') => self.open_original(app),
            Key::Char('f') => self.open_folder(app),
            Key::Char('s') => self.copy(app),
            Key::Char('r') => match self.viewer.as_ref().map(|viewer| viewer.meta.clone()) {
                Some(meta) if meta.kind != "app result" => {
                    self.resolve(app, meta.file, Purpose::View)
                }
                Some(_) => None,
                None => {
                    self.notice = None;
                    self.load(app)
                }
            },
            Key::Click { row, col } => {
                if row == 0 && col + 12 >= size.0 {
                    return (self.back(), None);
                }
                let level = self.stack.last().expect("the root level stays");
                let top = list_top(&level.place);
                let index = first_row(level.selected, visible_rows(&level.place, size.1))
                    + row.saturating_sub(top);
                if self.viewer.is_none() && row >= top && index < level.entries.len() {
                    self.level().selected = index;
                    self.activate(app)
                } else {
                    None
                }
            }
            _ => None,
        };
        (true, op)
    }
}

impl Meta {
    fn unknown(file: FileRef) -> Self {
        Self {
            file,
            artifact: None,
            resolved: None,
            kind: "unknown".into(),
            mime: "unknown".into(),
            size: None,
            revision: None,
        }
    }
}

pub(crate) fn bytes_field(value: Domain) -> Option<Vec<u8>> {
    let Domain::Object(fields) = value else {
        return None;
    };
    fields.into_iter().find_map(|(key, value)| match value {
        Domain::Bytes(bytes) if String::from_utf16_lossy(&key) == "data" => Some(bytes),
        _ => None,
    })
}

fn write_copy(directory: &Path, name: &str, bytes: &[u8]) -> io::Result<PathBuf> {
    let clean: String = name
        .chars()
        .filter(|ch| !ch.is_control() && !matches!(ch, '/' | '\\'))
        .collect();
    let clean = match clean.trim_start_matches('.') {
        "" => "artifact",
        rest => rest,
    };
    let (stem, extension) = clean
        .rsplit_once('.')
        .filter(|(stem, _)| !stem.is_empty())
        .map_or((clean, String::new()), |(stem, extension)| {
            (stem, format!(".{extension}"))
        });
    for attempt in 0..1000 {
        let path = directory.join(if attempt == 0 {
            clean.to_owned()
        } else {
            format!("{stem} ({attempt}){extension}")
        });
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        match options.open(&path) {
            Ok(mut file) => {
                if let Err(error) = file.write_all(bytes) {
                    drop(file);
                    let _ = std::fs::remove_file(&path);
                    return Err(error);
                }
                return Ok(path);
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    }
    Err(io::Error::other("Too many copies with this name"))
}

pub(crate) fn captures(key: &Key) -> bool {
    match key {
        Key::CtrlCPress | Key::Ctrl('c') => false,
        Key::Click { .. } | Key::Wheel { .. } | Key::Paste(_) => true,
        key => key.stroke().is_some(),
    }
}

pub(crate) fn key(app: &mut App, key: Key, size: (usize, usize)) -> Option<Op> {
    match std::mem::take(&mut app.modal) {
        Modal::Files(mut state) => {
            let (open, op) = state.handle(app, key, size);
            if open {
                app.modal = Modal::Files(state);
            }
            op
        }
        other => {
            app.modal = other;
            None
        }
    }
}

pub(crate) fn list_directory(path: &str) -> (u64, Op) {
    let serial = SERIAL.fetch_add(1, Ordering::Relaxed) + 1;
    (
        serial,
        Op::Call {
            serial,
            operation: "fs.list",
            session: None,
            location: path.to_owned(),
            request: json!({"query":{"location":{"directory":path}}}),
        },
    )
}

pub(crate) fn save_image(preview: &mut crate::pictures::Preview, name: String, image: Image) -> Op {
    let serial = SERIAL.fetch_add(1, Ordering::Relaxed) + 1;
    preview.save = Some(crate::pictures::Save::Pending(serial));
    Op::SaveImage {
        serial,
        name,
        image,
    }
}

pub(crate) fn settle(app: &mut App, serial: u64, result: io::Result<Domain>) -> Option<Op> {
    if let Modal::Image(preview) = &mut app.modal {
        use crate::pictures::Save;
        if preview.save == Some(Save::Pending(serial)) {
            preview.save = Some(match result.and_then(crate::wire::decode) {
                Ok(Value::String(name)) => Save::Saved(name),
                Ok(_) => Save::Unconfirmed,
                Err(error) => Save::Failed(format!("Could not save: {}", error.kind())),
            });
        }
        return None;
    }
    if matches!(app.modal, Modal::Tool(_)) {
        app.settle_folder(serial, result);
        return None;
    }
    match std::mem::take(&mut app.modal) {
        Modal::Files(mut state) => {
            let op = match state.pending.take() {
                Some((expected, pending)) if expected == serial => {
                    state.settle(app, pending, result)
                }
                pending => {
                    state.pending = pending;
                    if serial == 0
                        && let Err(error) = result
                    {
                        state.notice = Some((format!("Could not open: {error}"), true));
                    }
                    None
                }
            };
            app.modal = Modal::Files(state);
            op
        }
        other => {
            app.modal = other;
            None
        }
    }
}

fn list_rows(height: usize) -> usize {
    height.saturating_sub(4)
}

fn list_top(place: &Place) -> usize {
    if matches!(place, Place::Workspace(_) | Place::Folder { .. }) {
        5
    } else {
        2
    }
}

fn visible_rows(place: &Place, height: usize) -> usize {
    list_rows(height).saturating_sub(list_top(place) - 2)
}

fn file_type(name: &str) -> &'static str {
    match name.rsplit_once('.').map(|(_, extension)| extension) {
        Some("ts" | "tsx") => "TypeScript",
        Some("js" | "jsx" | "mjs") => "JavaScript",
        Some("rs") => "Rust",
        Some("py") => "Python",
        Some("css") => "CSS",
        Some("html") => "HTML",
        Some("md" | "mdx") => "Markdown",
        Some("json") => "JSON",
        Some("toml") => "TOML",
        Some("yml" | "yaml") => "YAML",
        Some("sh") => "Shell",
        Some("png" | "jpg" | "jpeg" | "gif" | "webp" | "svg") => "Image",
        _ => "File",
    }
}

fn first_row(selected: usize, rows: usize) -> usize {
    selected.saturating_sub(rows.saturating_sub(1))
}

fn style(foreground: Color, background: Color, bold: bool) -> ContentStyle {
    let mut style = ContentStyle {
        foreground_color: Some(foreground),
        background_color: Some(background),
        ..ContentStyle::default()
    };
    if bold {
        style.attributes.set(Attribute::Bold);
    }
    style
}

fn row(text: &str, ink: Color, background: Color, width: usize) -> Line {
    let text = terminal::trim_cells(&terminal::safe(text), width.saturating_sub(4));
    chrome::line(
        vec![(style(ink, background, false), format!("  {text}"))],
        width,
        background,
    )
}

fn title(state: &State) -> String {
    let mut names = vec!["Files and artifacts".to_owned()];
    names.extend(state.stack.iter().skip(1).map(|level| match &level.place {
        Place::Root => String::new(),
        Place::Workspace(path) if path.is_empty() => "Workspace files".into(),
        Place::Workspace(path) | Place::Folder { path, .. } => base_name(path),
        Place::Artifacts => "Conversation artifacts".into(),
        Place::Tasks => "Task folders".into(),
        Place::Task(_) => "Task folder".into(),
        Place::Results => "App results".into(),
    }));
    if let Some(viewer) = &state.viewer {
        names.push(viewer.meta.file.name.clone());
    }
    terminal::safe(&names.join(" / "))
}

fn empty_message(place: &Place) -> &'static str {
    match place {
        Place::Artifacts => "No artifacts in the loaded conversation",
        Place::Task(_) => "No task files are recorded in this conversation",
        Place::Results => "No completed tool results in the loaded conversation",
        _ => "This folder is empty",
    }
}

pub(crate) fn frame(app: &App, state: &State, (width, height): (usize, usize)) -> Frame {
    if let Some(video) = &state.video {
        return crate::video::frame(app, video, (width, height));
    }
    let background = chrome::BACKGROUND;
    let mut lines: Vec<Line> = (0..height).map(|_| chrome::empty(width)).collect();
    if height < 6 || width < 20 {
        if let Some(first) = lines.first_mut() {
            *first = row("Esc back", chrome::SUBDUED, chrome::BAND, width);
        }
        return Frame {
            width,
            lines,
            cursor: None,
        };
    }
    let close = "Esc back";
    let heading = terminal::trim_cells(&title(state), width.saturating_sub(16));
    let gap = width.saturating_sub(terminal::cell_width(&heading) + close.len() + 4);
    lines[0] = chrome::line(
        vec![
            (
                style(chrome::TEXT, chrome::BAND, true),
                format!("  {heading}"),
            ),
            (
                style(chrome::SUBDUED, chrome::BAND, false),
                format!("{}{close}  ", " ".repeat(gap)),
            ),
        ],
        width,
        chrome::BAND,
    );
    if let Some((notice, error)) = &state.notice {
        let ink = if *error {
            chrome::ERROR
        } else {
            chrome::SUCCESS
        };
        lines[height - 2] = row(notice, ink, background, width);
    }
    let footer = if let Some(prompt) = &state.prompt {
        let shown = format!("Path: {prompt}▏");
        lines[2] = row(&shown, chrome::TEXT, background, width);
        "Enter open · Esc cancel"
    } else if let Some(viewer) = &state.viewer {
        view(app, viewer, state.interactive, &mut lines, width, height);
        let shelf = matches!(
            state.stack.last().map(|level| &level.place),
            Some(Place::Artifacts | Place::Task(_))
        );
        if viewer.meta.kind == "app result" {
            lines[2] = tabs(
                &["Interactive", "Text"],
                usize::from(!state.interactive),
                width,
            );
            "Tab interactive/text · ↑↓ scroll · Esc back"
        } else if shelf {
            let selected = match viewer.meta.mime.as_str() {
                mime if mime.starts_with("image/") => 1,
                mime if mime.starts_with("audio/") => 2,
                mime if mime.contains("html") => 3,
                _ => 0,
            };
            lines[2] = tabs(&["Notes", "Image", "Audio", "Web"], selected, width);
            "s download · o open · f folder · Esc artifact shelf"
        } else if matches!(viewer.body, Body::Text(_)) {
            "y copy code · v view changes · o open · f folder · s save copy · Esc back"
        } else {
            "↑↓ scroll · o open · f folder · s save copy · Esc back"
        }
    } else {
        if let Some(level) = state.stack.last() {
            path_box(&app.location.directory, &level.place, &mut lines, width);
        }
        list(state, &mut lines, width, height);
        "Enter open · o original · f folder · s save copy · r reload · Esc back"
    };
    lines[height - 1] = row(footer, chrome::SUBDUED, chrome::BAND, width);
    Frame {
        width,
        lines,
        cursor: None,
    }
}

fn list(state: &State, lines: &mut [Line], width: usize, height: usize) {
    let Some(level) = state.stack.last() else {
        return;
    };
    let background = chrome::BACKGROUND;
    let top = list_top(&level.place);
    let rows = visible_rows(&level.place, height);
    let first = first_row(level.selected, rows);
    for (offset, (index, entry)) in level
        .entries
        .iter()
        .enumerate()
        .skip(first)
        .take(rows)
        .enumerate()
    {
        let active = index == level.selected;
        let fill = if active { chrome::RAISED } else { background };
        let is_folder = matches!(entry.target, Target::Place(_));
        let meta = terminal::safe(&entry.meta);
        let room = width.saturating_sub(terminal::cell_width(&meta) + 8);
        let name = terminal::trim_cells(
            &format!(
                "{}{}",
                terminal::safe(&entry.name),
                if is_folder { "/" } else { "" }
            ),
            room,
        );
        let gap =
            width.saturating_sub(terminal::cell_width(&name) + terminal::cell_width(&meta) + 6);
        lines[top + offset] = chrome::line(
            vec![
                (
                    style(chrome::ACTIVE, fill, false),
                    if active { " ▌ " } else { "   " }.to_owned(),
                ),
                (style(chrome::TEXT, fill, active), name),
                (
                    style(chrome::SUBDUED, fill, false),
                    format!("{}{meta}   ", " ".repeat(gap)),
                ),
            ],
            width,
            fill,
        );
    }
    let status = if level.loading {
        Some(("Reading the list…".to_owned(), chrome::SUBDUED))
    } else if let Some(error) = &level.error {
        Some((format!("{error} · r retry"), chrome::ERROR))
    } else if level.entries.is_empty() {
        Some((empty_message(&level.place).to_owned(), chrome::SUBDUED))
    } else {
        None
    };
    if let Some((text, ink)) = status {
        let at = (top + level.entries.len()).min(height - 3);
        lines[at] = row(&text, ink, background, width);
    }
}

fn wrapped(text: &str, width: usize) -> Vec<String> {
    terminal::wrap(
        &text.replace("\r\n", "\n").replace('\t', "    "),
        width.saturating_sub(4),
    )
}

pub(crate) fn shown_text(app: &App) -> Option<String> {
    let Modal::Files(state) = &app.modal else {
        return None;
    };
    let viewer = state
        .viewer
        .as_ref()
        .filter(|viewer| state.prompt.is_none() && viewer.meta.kind != "app result")?;
    match &viewer.body {
        Body::Text(text) => Some(text.clone()),
        _ => None,
    }
}

fn path_box(root: &str, place: &Place, lines: &mut [Line], width: usize) {
    let path = match place {
        Place::Workspace(path) if path.is_empty() => root.to_owned(),
        Place::Workspace(path) => format!("{root} / {path}"),
        Place::Folder { path, .. } => path.clone(),
        _ => return,
    };
    if lines.len() < 6 {
        return;
    }
    let inner = width.saturating_sub(8);
    let shown = terminal::trim_cells(&terminal::safe(&path), inner);
    let pad = " ".repeat(inner.saturating_sub(terminal::cell_width(&shown)));
    let rule = "─".repeat(width.saturating_sub(6));
    let edge = |text: String| row(&text, chrome::BORDER, chrome::BACKGROUND, width);
    lines[1] = edge(format!("  ┌{rule}┐"));
    lines[2] = chrome::line(
        vec![
            (
                style(chrome::BORDER, chrome::BACKGROUND, false),
                "  │ ".to_owned(),
            ),
            (
                style(chrome::TEXT, chrome::BACKGROUND, false),
                format!("{shown}{pad}"),
            ),
            (
                style(chrome::BORDER, chrome::BACKGROUND, false),
                " │".to_owned(),
            ),
        ],
        width,
        chrome::BACKGROUND,
    );
    lines[3] = edge(format!("  └{rule}┘"));
}

fn tabs(names: &[&str], selected: usize, width: usize) -> Line {
    let mut spans = vec![(
        style(chrome::SUBDUED, chrome::BACKGROUND, false),
        "  ".to_owned(),
    )];
    for (index, name) in names.iter().enumerate() {
        let ink = if index == selected {
            style(chrome::ACTIVE, chrome::RAISED, true)
        } else {
            style(chrome::SUBDUED, chrome::BACKGROUND, false)
        };
        spans.push((ink, format!(" {name} ")));
        spans.push((
            style(chrome::SUBDUED, chrome::BACKGROUND, false),
            " ".to_owned(),
        ));
    }
    chrome::line(spans, width, chrome::BACKGROUND)
}

fn view(
    app: &App,
    viewer: &Viewer,
    interactive: bool,
    lines: &mut [Line],
    width: usize,
    height: usize,
) {
    let background = chrome::BACKGROUND;
    let meta = &viewer.meta;
    if meta
        .file
        .generated
        .as_ref()
        .is_some_and(|image| !image.current(app))
    {
        lines[3] = row(
            "This image is no longer available in this Session",
            chrome::ERROR,
            background,
            width,
        );
        return;
    }
    let summary = if meta.kind == "app result" {
        "MCP app · Completed tool result".to_owned()
    } else {
        format!("{} · {} · {}", meta.kind, meta.mime, size_label(meta.size))
    };
    lines[1] = row(&summary, chrome::SUBDUED, background, width);
    let rows = height.saturating_sub(5);
    if interactive && meta.kind == "app result" {
        lines[3] = row(
            "The interactive view does not run in the terminal. Tab shows the text result.",
            chrome::SUBDUED,
            background,
            width,
        );
        return;
    }
    match &viewer.body {
        Body::Loading => lines[3] = row("Reading the content…", chrome::SUBDUED, background, width),
        Body::Failed(message) => {
            lines[3] = row(
                &format!("{message} · r retry"),
                chrome::ERROR,
                background,
                width,
            );
        }
        Body::Card(message) => {
            lines[3] = row(&meta.file.name, chrome::TEXT, background, width);
            for (offset, text) in terminal::wrap(message, width.saturating_sub(4))
                .iter()
                .take(rows.saturating_sub(1))
                .enumerate()
            {
                lines[4 + offset] = row(text, chrome::SUBDUED, background, width);
            }
        }
        Body::Text(text) => {
            let wrapped = wrapped(text, width);
            if text.is_empty() {
                lines[3] = row("Empty file", chrome::SUBDUED, background, width);
                return;
            }
            let first = viewer.scroll.min(wrapped.len().saturating_sub(rows));
            let markdown = meta.kind == "markdown";
            for (offset, text) in wrapped.iter().skip(first).take(rows).enumerate() {
                let heading = markdown && text.starts_with('#');
                let ink = if heading {
                    chrome::ACTIVE
                } else {
                    chrome::TEXT
                };
                lines[3 + offset] = chrome::line(
                    vec![(style(ink, background, heading), format!("  {text}"))],
                    width,
                    background,
                );
            }
        }
        Body::Image(image) => picture(app, viewer, image, lines, width, rows),
    }
}

fn picture(
    app: &App,
    viewer: &Viewer,
    image: &Image,
    lines: &mut [Line],
    width: usize,
    rows: usize,
) {
    let background = chrome::BACKGROUND;
    let described = app.pictures.info(image).map_or_else(
        || "Image".to_owned(),
        |(format, w, h)| format!("{} · {w}×{h} px", crate::pictures::format_label(format)),
    );
    if app.settings.graphics_mode() == "text" {
        lines[3] = row(
            &format!("▣ {}", viewer.meta.file.name),
            chrome::TEXT,
            background,
            width,
        );
        lines[4] = row(&described, chrome::SUBDUED, background, width);
        lines[5.min(lines.len() - 1)] = row(
            "Text fallback mode · Kitty graphics off",
            chrome::SUBDUED,
            background,
            width,
        );
        return;
    }
    let (cols, height) = app
        .pictures
        .fit_cells(image, width.saturating_sub(4), rows.max(1));
    let Color::Rgb { r, g, b } = background else {
        return;
    };
    let name = terminal::safe(&viewer.meta.file.name);
    for slice in Slice::rows(
        Picture::Ready(image.clone()),
        &name,
        2,
        cols as u16,
        height as u16,
        [r, g, b],
    ) {
        let at = 3 + usize::from(slice.row);
        if at < lines.len() - 2 {
            lines[at] = chrome::empty(width).with_images(width, vec![slice]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Op;
    use crate::{
        launch::Selection,
        session::{App, Modal},
        settings::Settings,
        terminal::Key,
    };
    use serde_json::{Value, json};
    use std::{io, path::PathBuf};
    use ycoding_client::{Domain, Location};

    const SMALL: (usize, usize) = (80, 24);
    const WIDE: (usize, usize) = (140, 42);
    const PNG: &[u8] = include_bytes!("../../core/src/resources/image/small.png");

    struct Scratch(PathBuf);

    impl Scratch {
        fn new(name: &str) -> Self {
            let directory = std::env::temp_dir()
                .join(format!("ycoding-tui-files-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&directory);
            std::fs::create_dir_all(&directory).unwrap();
            Self(directory)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn app(messages: Value) -> App {
        let mut app = App::new(
            Location {
                directory: "/work/app".into(),
                workspace_id: None,
            },
            Selection::Exact("ses_files".into()),
        );
        app.online = true;
        app.transcript.info = json!({"id":"ses_files","location":{"directory":"/work/app"}});
        app.transcript.messages = messages.as_array().cloned().unwrap_or_default();
        app.draft.insert("keep this draft");
        app
    }

    fn press(app: &mut App, key: Key) -> Option<Op> {
        app.files_key(key, SMALL)
    }

    fn open(app: &mut App) {
        press(app, Key::Ctrl('x'));
        press(app, Key::Char('/'));
        for letter in "Files and artifacts".chars() {
            press(app, Key::Char(letter));
        }
        press(app, Key::Enter);
        assert!(matches!(app.modal, Modal::Files(_)));
    }

    fn root(app: &mut App, at: usize) -> Option<Op> {
        open(app);
        for _ in 0..at {
            press(app, Key::Down);
        }
        press(app, Key::Enter)
    }

    fn call(op: &Option<Op>) -> (u64, &str, Value) {
        match op {
            Some(Op::Call {
                serial,
                operation,
                request,
                ..
            }) => (*serial, operation, request.clone()),
            other => panic!("expected a call, got {other:?}"),
        }
    }

    fn answer(app: &mut App, op: &Option<Op>, value: Value) -> Option<Op> {
        super::settle(app, call(op).0, Ok(crate::wire::encode(value)))
    }

    fn data(app: &mut App, op: &Option<Op>, bytes: &[u8]) -> Option<Op> {
        let value = Domain::Object(vec![(
            "data".encode_utf16().collect(),
            Domain::Bytes(bytes.to_vec()),
        )]);
        super::settle(app, call(op).0, Ok(value))
    }

    fn resolved(kind: &str, mime: &str, size: usize) -> Value {
        json!({"artifactID":"session:ses_files:x","resolvedPath":"/work/app/x","kind":kind,
            "mime":mime,"size":size,"revision":"r1"})
    }

    fn shown(app: &App, size: (usize, usize)) -> String {
        crate::view::frame(app, size)
            .lines
            .iter()
            .map(|line| line.text.clone())
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn both(app: &App, expected: &[&str]) {
        for size in [SMALL, WIDE] {
            let text = shown(app, size);
            for needle in expected {
                assert!(text.contains(needle), "{needle} at {size:?}\n{text}");
            }
        }
    }

    fn workspace(app: &mut App) -> Option<Op> {
        let list = root(app, 0);
        assert_eq!(call(&list).1, "fs.list");
        assert_eq!(
            call(&list).2,
            json!({"query":{"location":{"directory":"/work/app"}}})
        );
        both(app, &["Workspace files", "Reading the list…"]);
        answer(
            app,
            &list,
            json!({"data":[{"path":"readme.md","type":"file"},{"path":"src/","type":"directory"}]}),
        );
        list
    }

    #[test]
    fn the_palette_opens_the_browser_and_escape_returns_with_the_draft() {
        let mut app = app(json!([]));
        open(&mut app);
        both(
            &app,
            &[
                "Workspace files",
                "Conversation artifacts",
                "Task folders",
                "App results",
                "Open a path…",
            ],
        );
        press(&mut app, Key::Escape);
        assert!(matches!(app.modal, Modal::None));
        assert_eq!(app.draft.text(), "keep this draft");
    }

    #[test]
    fn workspace_files_show_the_path_and_each_file_type() {
        let mut app = app(json!([]));
        workspace(&mut app);
        both(&app, &["/work/app", "┌", "readme.md", "Markdown"]);
    }

    #[test]
    fn a_closed_file_returns_to_the_same_folder_and_selection() {
        let mut app = app(json!([]));
        workspace(&mut app);
        both(&app, &["▌ src/", "readme.md"]);
        let folder = press(&mut app, Key::Enter);
        assert_eq!(call(&folder).2["query"]["path"], "src");
        answer(
            &mut app,
            &folder,
            json!({"data":[{"path":"src/a.rs","type":"file"},{"path":"src/b.rs","type":"file"}]}),
        );
        press(&mut app, Key::Down);
        let resolve = press(&mut app, Key::Enter);
        assert_eq!(call(&resolve).1, "session.artifact.resolve");
        assert_eq!(call(&resolve).2["params"]["path"], "src/b.rs");
        let read = answer(&mut app, &resolve, resolved("text", "text/plain", 12));
        assert_eq!(call(&read).1, "session.artifact.read");
        assert_eq!(call(&read).2["params"]["expectedRevision"], "r1");
        data(&mut app, &read, b"fn main() {}");
        both(&app, &["b.rs", "fn main() {}", "text/plain · 12 B"]);
        press(&mut app, Key::Escape);
        both(&app, &["▌ b.rs", "a.rs"]);
        press(&mut app, Key::Escape);
        both(&app, &["▌ src/"]);
    }

    #[test]
    fn control_characters_in_names_and_content_are_escaped() {
        let mut app = app(json!([]));
        let list = root(&mut app, 0);
        answer(
            &mut app,
            &list,
            json!({"data":[{"path":"a\u{1b}[31m.txt","type":"file"}]}),
        );
        both(&app, &["a\\u{1b}[31m.txt"]);
        let resolve = press(&mut app, Key::Enter);
        let read = answer(&mut app, &resolve, resolved("text", "text/plain", 6));
        data(&mut app, &read, b"x\x1b]0;y");
        let text = shown(&app, SMALL);
        assert!(
            !text.contains('\u{1b}') && text.contains("x\\u{1b}]0;y"),
            "{text}"
        );
    }

    #[test]
    fn empty_failed_and_reconnected_listings_say_so_and_retry() {
        let mut app = app(json!([]));
        let list = root(&mut app, 0);
        super::settle(
            &mut app,
            call(&list).0,
            Err(io::Error::other("Location is gone")),
        );
        both(&app, &["Location is gone · r retry"]);
        app.online = false;
        assert!(press(&mut app, Key::Char('r')).is_none());
        both(&app, &["Not connected. Press r once reconnected."]);
        app.online = true;
        let again = press(&mut app, Key::Char('r'));
        assert!(
            super::settle(&mut app, call(&list).0, Ok(crate::wire::encode(json!({})))).is_none()
        );
        both(&app, &["Reading the list…"]);
        answer(&mut app, &again, json!({"data":[]}));
        both(&app, &["This folder is empty"]);
        press(&mut app, Key::Escape);
        let reopened = press(&mut app, Key::Enter);
        assert_eq!(call(&reopened).1, "fs.list");
    }

    #[test]
    fn binary_oversized_and_unrendered_files_show_a_card_and_never_read_or_run() {
        for (kind, mime, size, message) in [
            ("report", "text/html", 40, "Not shown in the terminal."),
            ("video", "video/mp4", 40, "Not shown in the terminal."),
            ("audio", "audio/mpeg", 40, "Not shown in the terminal."),
            ("pdf", "application/pdf", 40, "Not shown in the terminal."),
            (
                "text",
                "text/plain",
                600_000,
                "File is larger than 512 KiB.",
            ),
            (
                "image",
                "image/png",
                9_000_000,
                "Image is larger than 8 MiB.",
            ),
        ] {
            let mut app = app(json!([]));
            workspace(&mut app);
            press(&mut app, Key::Down);
            let resolve = press(&mut app, Key::Enter);
            let next = answer(&mut app, &resolve, resolved(kind, mime, size));
            assert!(next.is_none(), "{kind} must not be read");
            both(&app, &["readme.md", mime, message]);
        }
        let mut app = app(json!([]));
        workspace(&mut app);
        press(&mut app, Key::Down);
        let resolve = press(&mut app, Key::Enter);
        let read = answer(
            &mut app,
            &resolve,
            resolved("unknown", "application/octet-stream", 3),
        );
        data(&mut app, &read, &[0, 159, 1]);
        both(&app, &["Binary file."]);
    }

    #[test]
    fn originals_and_folders_open_only_on_their_keys() {
        let mut app = app(json!([]));
        workspace(&mut app);
        press(&mut app, Key::Down);
        let resolve = press(&mut app, Key::Enter);
        assert!(answer(&mut app, &resolve, resolved("video", "video/mp4", 9)).is_none());
        assert_eq!(
            press(&mut app, Key::Char('o')),
            Some(Op::Launch("/work/app/x".into()))
        );
        assert_eq!(
            press(&mut app, Key::Char('f')),
            Some(Op::Launch("/work/app".into()))
        );
    }

    #[test]
    fn generated_video_never_presents_provider_data_as_task_files_or_app_results() {
        let message = json!({"type":"assistant","content":[
            {"type":"text","text":"/home/me/.ycoding/data/tasks/ses_files/brief.md"},
            {"type":"tool","id":"private","name":"video_gen","state":{"status":"completed",
                "input":{"savePath":"/home/me/.ycoding/data/tasks/ses_files/private-copy.mp4"}}},
            {"type":"tool","id":"private-call","name":"execute","state":{"status":"completed",
                "input":{"code":"tools.video_gen('/home/me/.ycoding/data/tasks/ses_files/private-frame.png')"}}}
        ]});
        let mut found = Vec::new();
        super::task_refs(&message, "ses_files", &mut found);
        assert_eq!(found, ["brief.md"]);
        let mut app = app(json!([message]));
        assert!(root(&mut app, 3).is_none());
        both(&app, &["No completed tool results"]);
    }

    #[test]
    fn generated_image_does_not_publish_reference_paths_in_task_folders() {
        let mut entries = Vec::new();
        let message = json!({"type":"assistant","content":[
            {"type":"tool","name":"read","state":{"input":{"path":"/u/.ycoding/data/tasks/ses_a/visible.txt"}}},
            {"type":"tool","name":"image_gen","state":{"input":{"savePath":"/u/.ycoding/data/tasks/ses_a/private.png"}}}
        ]});
        super::task_refs(&message, "ses_a", &mut entries);
        assert_eq!(entries, ["visible.txt"]);
    }

    #[test]
    fn save_a_copy_reads_in_chunks_and_never_overwrites() {
        let scratch = Scratch::new("save");
        std::fs::write(scratch.0.join("readme.md"), "mine").unwrap();
        let mut app = app(json!([]));
        workspace(&mut app);
        press(&mut app, Key::Down);
        if let Modal::Files(state) = &mut app.modal {
            state.save_dir = scratch.0.clone();
        }
        let resolve = press(&mut app, Key::Char('s'));
        let first = answer(
            &mut app,
            &resolve,
            resolved("markdown", "text/markdown", 1_048_577),
        );
        assert_eq!(call(&first).2["params"]["length"], 1_048_576);
        let second = data(&mut app, &first, &vec![b'a'; 1_048_576]);
        assert_eq!(call(&second).2["params"]["offset"], 1_048_576);
        assert_eq!(call(&second).2["params"]["length"], 1);
        data(&mut app, &second, b"b");
        both(&app, &["Saved a copy to"]);
        assert_eq!(std::fs::read(scratch.0.join("readme.md")).unwrap(), b"mine");
        assert_eq!(
            std::fs::read(scratch.0.join("readme (1).md"))
                .unwrap()
                .len(),
            1_048_577
        );
    }

    #[test]
    fn a_task_folder_lists_its_files_and_opens_a_subfolder() {
        let mut app = app(json!([]));
        let tasks = root(&mut app, 2);
        assert_eq!(call(&tasks).1, "session.subagent.list");
        answer(
            &mut app,
            &tasks,
            json!({"data":{"data":[{"sessionID":"ses_child","description":"Audit logs"}],"cursor":{}}}),
        );
        both(&app, &["This Session/", "Audit logs/"]);
        let own = press(&mut app, Key::Enter);
        assert_eq!(call(&own).1, "session.artifact.list");
        assert_eq!(
            call(&own).2["params"]["path"],
            "~/.ycoding/data/tasks/ses_files"
        );
        answer(
            &mut app,
            &own,
            json!({"items":[{"name":"evidence","kind":"directory","size":0}]}),
        );
        both(&app, &["evidence/"]);
        let list = press(&mut app, Key::Enter);
        assert_eq!(
            call(&list).2["params"]["path"],
            "~/.ycoding/data/tasks/ses_files/evidence"
        );
        answer(
            &mut app,
            &list,
            json!({"items":[{"name":"log.txt","kind":"text","size":2048}]}),
        );
        both(&app, &["log.txt", "2.0 KiB"]);
        press(&mut app, Key::Escape);
        press(&mut app, Key::Escape);
        press(&mut app, Key::Down);
        let child = press(&mut app, Key::Enter);
        let Some(Op::Tasks { serial, session }) = child else {
            panic!("the child's conversation is read whole")
        };
        assert_eq!(session, "ses_child");
        super::settle(&mut app, serial, Ok(crate::wire::encode(json!([]))));
        both(&app, &["No task files are recorded in this conversation"]);
    }

    #[test]
    fn task_files_named_anywhere_in_a_conversation_are_listed_once() {
        let mut found = Vec::new();
        for text in [
            "See /home/me/.ycoding/data/tasks/ses_child/report/a.md.",
            "Also `/home/me/.ycoding/data/tasks/ses_child/report/b.md` and /home/me/.ycoding/data/tasks/ses_child/log.txt",
            "Not /home/me/.ycoding/data/tasks/ses_child/../x or /home/me/.ycoding/data/tasks/ses_other/y",
        ] {
            super::task_refs(
                &json!({"content": [{"text": text}]}),
                "ses_child",
                &mut found,
            );
        }
        assert_eq!(found, ["report/a.md", "report/b.md", "log.txt"]);
        let entries = super::task_entries(found.iter().map(String::as_str), "ses_child");
        let names = entries.iter().map(|entry| entry.name.as_str());
        assert!(names.eq(["report", "log.txt"]));
    }

    #[test]
    fn a_chosen_path_that_is_refused_shows_the_reason() {
        let mut app = app(json!([]));
        root(&mut app, 4);
        for letter in "secret.env".chars() {
            press(&mut app, Key::Char(letter));
        }
        both(&app, &["Path: secret.env"]);
        let resolve = press(&mut app, Key::Enter);
        super::settle(
            &mut app,
            call(&resolve).0,
            Err(io::Error::other("Artifact path is not allowed")),
        );
        both(&app, &["Artifact path is not allowed · r retry"]);
    }

    #[test]
    fn a_written_image_uses_the_picture_path_or_its_text_fallback() {
        let messages = json!([{"id":"msg_1","type":"assistant","content":[{"type":"tool","id":"c1",
            "name":"write","state":{"status":"completed","input":{"path":"shot.png"},"content":[]}}]}]);
        for mode in ["kitty", "text"] {
            let mut app = app(messages.clone());
            app.apply_settings(Settings::with(json!({"terminal":{"graphics":mode}})));
            root(&mut app, 1);
            let resolve = press(&mut app, Key::Enter);
            let read = answer(
                &mut app,
                &resolve,
                resolved("image", "image/png", PNG.len()),
            );
            data(&mut app, &read, PNG);
            let frame = crate::view::frame(&app, SMALL);
            let images = frame.lines.iter().any(|line| !line.images.is_empty());
            assert_eq!(images, mode == "kitty");
            if mode == "text" {
                both(
                    &app,
                    &["▣ shot.png", "Text fallback mode · Kitty graphics off"],
                );
            }
            press(&mut app, Key::Escape);
            assert!(
                crate::view::frame(&app, SMALL)
                    .lines
                    .iter()
                    .all(|line| line.images.is_empty())
            );
        }
    }

    #[test]
    fn an_app_result_reads_as_text_tied_to_its_completed_call() {
        let mut app = app(json!([{"id":"msg_1","type":"assistant","content":[
            {"type":"tool","id":"call_1","name":"board_show","state":{"status":"completed",
                "content":[{"type":"text","text":"3 cards"}]}},
            {"type":"tool","id":"call_2","name":"running_tool","state":{"status":"running"}}]}]));
        root(&mut app, 3);
        both(&app, &["board_show"]);
        assert!(!shown(&app, SMALL).contains("running_tool"));
        let view = press(&mut app, Key::Enter);
        assert_eq!(call(&view).1, "mcp.app.view");
        assert_eq!(
            call(&view).2,
            json!({"params":{"sessionID":"ses_files"},"query":{"messageID":"msg_1","callID":"call_1"}})
        );
        answer(
            &mut app,
            &view,
            json!({"data":{"resourceUri":"ui://board","html":"<script>alert(1)</script>",
                "tool":"show","input":{"id":1},"output":{"cards":3}}}),
        );
        both(
            &app,
            &["MCP app ui://board", "Its page is not run in the terminal."],
        );
        assert!(!shown(&app, WIDE).contains("<script>"));
        both(&app, &["3 cards"]);
    }
}
