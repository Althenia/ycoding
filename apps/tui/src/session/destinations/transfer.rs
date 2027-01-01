use super::{Action, App, Content, Detail, Do, Modal, Next, Origin, Row, Value, field, json};
use crate::{
    export::Partial,
    files::{self, FileRef},
    history::{self, Clip},
    switcher, terminal,
    whole::{self, Step},
    wire,
};
use futures_channel::oneshot;
use futures_util::future::{Either, select};
use ring::digest::{Context, SHA256};
use std::{
    fmt,
    io::{self, Seek as _, Write as _},
    pin::pin,
    sync::atomic::{AtomicU64, Ordering},
};
use ycoding_client::{Client, Location, Scope};

const SAMPLE: usize = 32 * 1024;
const COPY_LIMIT: usize = 64 * 1024 * 1024;
const LINK_LIMIT: usize = 8 * 1024 * 1024;
const PRIVATE: &str = "The Session changed. Review the current transcript before continuing.";
const CHANGED: &str = "This attachment changed. Select it and review a new preview.";
static SERIAL: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Format {
    Preview,
    Markdown,
    Plain,
    Structured,
    File,
}

impl Format {
    fn title(self) -> &'static str {
        match self {
            Self::Preview => "Private preview",
            Self::Markdown => "Markdown",
            Self::Plain => "Plain text",
            Self::Structured => "Structured data",
            Self::File => "Single attachment",
        }
    }
    fn extension(self) -> &'static str {
        match self {
            Self::Preview | Self::Plain => "txt",
            Self::Structured => "json",
            Self::Markdown => "md",
            Self::File => "bin",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(super) enum Intent {
    Select(Format),
    Pick,
    File(FileRef),
    Clear,
    Save,
    Copy,
    Back,
    Inspect,
}

#[derive(Default)]
pub(super) struct State {
    pending: Option<(u64, oneshot::Sender<()>)>,
    picked: Option<FileRef>,
    choices: Option<Vec<FileRef>>,
    preview: Option<Preview>,
    saved: Option<String>,
}

struct Preview {
    format: Format,
    sample: String,
    bytes: usize,
    messages: usize,
    digest: [u8; 32],
    revision: Option<String>,
}

impl State {
    fn busy(&self) -> bool {
        self.pending
            .as_ref()
            .is_some_and(|(_, tx)| !tx.is_canceled())
    }

    pub(super) fn owns_keys(&self) -> bool {
        self.preview.is_some() || self.choices.is_some() || self.busy() || self.saved.is_some()
    }

    pub(super) fn back(&mut self) -> bool {
        if !self.owns_keys() {
            return false;
        }
        self.pending = None;
        self.choices = None;
        self.preview = None;
        self.saved = None;
        true
    }

    pub(super) fn content(&self, detail: &Detail, app: &App) -> Content {
        let row =
            |label: &str, value: &str, action: Intent| Row::new(label, value, Do::Transfer(action));
        if self.owns_keys()
            && let Err(error) = detail.origin.verified(app)
        {
            return Content::new(error, [row("Return", "Esc", Intent::Back)]);
        }
        if self.busy() {
            return Content::new(
                "Checking the current Session…",
                [row("Cancel", "Esc", Intent::Back)],
            );
        }
        if let Some(path) = self.saved.as_deref() {
            return Content::new(
                "Saved locally",
                [
                    Row::fact("Saved file", path).describe(path),
                    row("Return", "Esc", Intent::Back),
                ],
            );
        }
        if let Some(choices) = &self.choices {
            let mut rows = Vec::new();
            if detail.id == "share" {
                rows.push(row("Do not include artifacts", "Off", Intent::Clear));
            }
            for file in choices {
                let source = file.digest.as_ref().map_or_else(
                    || file.path.clone(),
                    |id| format!("Attachment · {}", terminal::trim_cells(id, 13)),
                );
                rows.push(
                    row(&file.name, &source, Intent::File(file.clone())).describe(format!(
                        "{} · {}",
                        file.name,
                        file.digest.as_deref().unwrap_or(&file.path)
                    )),
                );
            }
            rows.push(row("Return", "Esc", Intent::Back));
            return Content::new(
                if choices.is_empty() {
                    "No linked files in the recorded history"
                } else {
                    "Choose one file · current Session only"
                },
                rows,
            );
        }
        if let Some(preview) = &self.preview {
            let count = if preview.format == Format::File {
                format!("{} bytes", preview.bytes)
            } else {
                format!("{} messages · {} bytes", preview.messages, preview.bytes)
            };
            let mut rows = vec![
                row("Save locally", "New file", Intent::Save).describe(format!(
                    "{} · {count}. No publication or replacement of existing files.",
                    preview.format.title()
                )),
            ];
            if preview.format != Format::File {
                let excerpt = terminal::trim_cells(
                    &terminal::safe(preview.sample.lines().next().unwrap_or_default()),
                    56,
                );
                rows.push(row("Inspect text", &count, Intent::Inspect).describe(excerpt));
                rows.push(row("Copy text", "Clipboard", Intent::Copy));
            }
            if let Some(file) = &self.picked {
                rows.push(Row::fact("Selected file", &file.name).describe(format!(
                    "{} · {}",
                    file.source(),
                    preview.revision.as_deref().unwrap_or_default()
                )));
            }
            rows.push(row("Cancel", "Esc", Intent::Back));
            return Content::new(preview.format.title(), rows);
        }
        if detail.id == "share" {
            Content::new("Review the audience and included files.",[
                Row::fact("Visibility","Private (local)").describe("This creates a private text preview. It grants no access and publishes nothing."),
                row("Include artifacts",self.picked.as_ref().map_or("Off",|file|&file.name),Intent::Pick).describe("Include one named file only when selected."),
                row("Create preview","Local",Intent::Select(Format::Preview)).describe("Read the saved transcript. Saving and copying are separate actions."),
            ])
        } else {
            Content::new(
                "Choose an output format.",
                [
                    row("Markdown", ".md", Intent::Select(Format::Markdown)),
                    row("Plain text", ".txt", Intent::Select(Format::Plain)),
                    row(
                        "Structured data",
                        ".json",
                        Intent::Select(Format::Structured),
                    ),
                    row("Single attachment", "Choose", Intent::Pick),
                ],
            )
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Purpose {
    Choose,
    Review,
    Save,
    Copy,
}

pub(crate) struct Job {
    serial: u64,
    origin: Origin,
    purpose: Purpose,
    format: Format,
    file: Option<FileRef>,
    expected: Option<[u8; 32]>,
    revision: Option<String>,
    cancel: Option<oneshot::Receiver<()>>,
    result: Option<Prepared>,
}

impl fmt::Debug for Job {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Private")
            .field("serial", &self.serial)
            .finish_non_exhaustive()
    }
}

impl PartialEq for Job {
    fn eq(&self, other: &Self) -> bool {
        self.serial == other.serial
    }
}

enum Prepared {
    Choices(Vec<FileRef>),
    Preview(Preview),
    Save(Partial),
    Copy(String),
}

impl Detail {
    pub(super) fn transfer_action(&mut self, app: &App, intent: Intent) -> Next {
        if intent == Intent::Back {
            self.transfer.back();
            self.reset();
            return Next::Stay;
        }
        if self.transfer.busy() {
            return Next::Stay;
        }
        if let Err(reason) = self.origin.verified(app) {
            self.transfer = State::default();
            self.fail(reason);
            return Next::Stay;
        }
        let (purpose, format) = match intent {
            Intent::Select(format) => (Purpose::Review, format),
            Intent::Pick => (Purpose::Choose, Format::File),
            Intent::Clear => {
                self.transfer = State::default();
                self.reset();
                return Next::Stay;
            }
            Intent::File(file) => {
                if !self
                    .transfer
                    .choices
                    .as_ref()
                    .is_some_and(|items| items.contains(&file))
                    || Some(&file.session) != app.id.as_ref()
                {
                    self.fail(CHANGED);
                    return Next::Stay;
                }
                self.transfer.choices = None;
                self.transfer.picked = Some(file);
                self.reset();
                if self.id == "share" {
                    self.selected = 2;
                    return Next::Stay;
                }
                (Purpose::Review, Format::File)
            }
            Intent::Inspect => {
                if let Some(preview) = &self.transfer.preview {
                    let mut text = preview.sample.clone();
                    if text.len() < preview.bytes {
                        text.push_str(
                            "\n\nPreview shortened · the complete text is included when you save.",
                        );
                    }
                    self.inspect = Some(super::Inspection::Detail(text));
                    self.scroll = 0;
                }
                return Next::Stay;
            }
            Intent::Copy | Intent::Save => {
                let Some(preview) = &self.transfer.preview else {
                    return Next::Stay;
                };
                (
                    if intent == Intent::Copy {
                        Purpose::Copy
                    } else {
                        Purpose::Save
                    },
                    preview.format,
                )
            }
            Intent::Back => return Next::Stay,
        };
        let (tx, rx) = oneshot::channel();
        let serial = SERIAL.fetch_add(1, Ordering::Relaxed);
        let preview = self.transfer.preview.take();
        let job = Job {
            serial,
            origin: self.origin.clone(),
            purpose,
            format,
            file: self.transfer.picked.clone(),
            expected: preview.as_ref().map(|p| p.digest),
            revision: preview.and_then(|p| p.revision),
            cancel: Some(rx),
            result: None,
        };
        self.transfer.pending = Some((serial, tx));
        self.reset();
        Next::dispatch(Action::History(history::Op::Private(Box::new(job))))
    }
}

impl Job {
    pub(crate) async fn prepare(
        &mut self,
        client: &Client,
        location: &Location,
        session: Option<&str>,
    ) -> io::Result<()> {
        if self.origin.epoch != client.source_epoch()
            || &self.origin.location != location
            || self.origin.session.as_deref() != session
        {
            return Err(io::Error::other(PRIVATE));
        }
        let id = session.ok_or_else(|| io::Error::other(PRIVATE))?;
        let mut cancel = self
            .cancel
            .take()
            .ok_or_else(|| io::Error::other(PRIVATE))?;
        let prepared = {
            let read = pin!(self.read(client, id));
            match select(&mut cancel, read).await {
                Either::Left(_) => return Err(io::Error::other("Preview cancelled")),
                Either::Right((result, _)) => result,
            }
        };
        self.cancel = Some(cancel);
        self.result = Some(prepared?);
        Ok(())
    }

    async fn read(&self, client: &Client, id: &str) -> io::Result<Prepared> {
        let check = async || {
            let (location, info) = super::super::resolve_session_location(client, id).await?;
            if location != self.origin.location
                || info["time"]["archived"].is_number()
                || switcher::is_removed(&info)
            {
                return Err(io::Error::other(PRIVATE));
            }
            Ok(info)
        };
        let info = check().await?;
        let mut output = Output::new(self.purpose, self.format)?;
        let mut choices = Vec::new();
        let mut found = false;
        whole::read(client,id,|step| {
            match step {
                Step::Start(data)=>{
                    choices.clear();found=false;
                    let data=wire::readable(&data);
                    if data["id"]!=id || data["title"]!=info["title"] || data["time"]["archived"].is_number() || switcher::is_removed(&data){return Err(io::Error::other(PRIVATE));}
                    output.start(&data)?;
                }
                Step::Message(data)=>{
                    let data=wire::readable(&data);
                    if field(&data,"sessionID").is_some_and(|owner|owner!=id) {return Err(io::Error::other(PRIVATE));}
                    if self.purpose==Purpose::Choose||self.file.is_some(){
                        for file in files::linked(id,std::slice::from_ref(&data)) {
                            if self.purpose==Purpose::Choose && !choices.contains(&file){
                                if choices.len()>=512 {return Err(io::Error::other("More than 512 linked files. Open Files & artifacts to select a document."));}
                                choices.push(file);
                            }else if Some(&file)==self.file.as_ref(){found=true;}
                        }
                    }
                    if self.format!=Format::File {output.message(&data)?;}
                }
            }
            Ok(())
        }).await?;
        let mut revision = None;
        if self.purpose != Purpose::Choose
            && let Some(file) = &self.file
        {
            if !found || file.session != id {
                return Err(io::Error::other(CHANGED));
            }
            let (bytes, current) = linked(client, file, self.revision.as_deref()).await?;
            if self.format == Format::File {
                output.add(&bytes)?;
            } else {
                output.text(&format!("\n\nAttachment: {}\n", terminal::safe(&file.name)))?;
                match std::str::from_utf8(&bytes) {
                    Ok(text) if !text.contains('\0') => output.text(text)?,
                    _ => {
                        output.text("Base64\n")?;
                        output.text(&terminal::base64(&bytes))?;
                    }
                }
            }
            revision = Some(current);
        }
        if self.format == Format::Structured {
            output.text("]}\n")?;
        }
        let fresh = check().await?;
        if fresh["title"] != info["title"] {
            return Err(io::Error::other(PRIVATE));
        }
        if self.purpose == Purpose::Choose {
            return Ok(Prepared::Choices(choices));
        }
        let digest = output.hash.finish();
        if let Some(expected) = self.expected
            && expected.as_slice() != digest.as_ref()
        {
            return Err(io::Error::other(PRIVATE));
        }
        match self.purpose {
            Purpose::Save => Ok(Prepared::Save(
                output
                    .file
                    .ok_or_else(|| io::Error::other("No output file"))?,
            )),
            Purpose::Copy => Ok(Prepared::Copy(output.sample)),
            Purpose::Review => Ok(Prepared::Preview(Preview {
                format: self.format,
                sample: output.sample,
                bytes: output.bytes,
                messages: output.count,
                digest: digest
                    .as_ref()
                    .try_into()
                    .map_err(|_| io::Error::other(PRIVATE))?,
                revision,
            })),
            Purpose::Choose => unreachable!(),
        }
    }

    pub(crate) fn settle(mut self, app: &mut App, result: Result<Value, String>) -> Option<Clip> {
        let current = self.origin.verified(app).is_ok();
        let Modal::Tool(page) = &mut app.modal else {
            return None;
        };
        let detail = page.detail.as_deref_mut()?;
        if !detail
            .transfer
            .pending
            .as_ref()
            .is_some_and(|(serial, _)| *serial == self.serial)
        {
            return None;
        }
        detail.transfer.pending = None;
        detail.reset();
        if !current || detail.origin != self.origin {
            detail.transfer = State::default();
            detail.fail(PRIVATE);
            return None;
        }
        if let Err(reason) = result {
            detail.transfer = State::default();
            detail.fail(reason);
            return None;
        }
        match self.result.take()? {
            Prepared::Choices(choices) => detail.transfer.choices = Some(choices),
            Prepared::Preview(preview) => detail.transfer.preview = Some(preview),
            Prepared::Save(file) => match file.finish() {
                Ok(path) => detail.transfer.saved = Some(path),
                Err(error) => detail.fail(format!("Could not save: {error}")),
            },
            Prepared::Copy(text) => {
                return Some(Clip {
                    text,
                    success: Some("Private transcript copied"),
                    failure: "Could not copy the transcript",
                });
            }
        }
        None
    }
}

struct Output {
    format: Format,
    purpose: Purpose,
    hash: Context,
    bytes: usize,
    count: usize,
    sample: String,
    file: Option<Partial>,
}

impl Output {
    fn new(purpose: Purpose, format: Format) -> io::Result<Self> {
        let file = if purpose == Purpose::Save {
            Some(Partial::new(
                match format {
                    Format::Preview => "preview",
                    Format::File => "attachment",
                    _ => "session",
                },
                format.extension(),
            )?)
        } else {
            None
        };
        Ok(Self {
            format,
            purpose,
            hash: Context::new(&SHA256),
            bytes: 0,
            count: 0,
            sample: String::new(),
            file,
        })
    }

    fn add(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.bytes = self.bytes.saturating_add(bytes.len());
        self.hash.update(bytes);
        if let Some(file) = self.file.as_mut() {
            file.open.write_all(bytes)?;
        }
        Ok(())
    }

    fn text(&mut self, text: &str) -> io::Result<()> {
        if self.purpose == Purpose::Copy {
            if self.bytes.saturating_add(text.len()) > COPY_LIMIT {
                return Err(io::Error::other(
                    "This transcript exceeds the 64 MiB clipboard limit. Save it to a file instead.",
                ));
            }
            self.sample.push_str(text);
        } else if self.purpose == Purpose::Review && self.sample.len() < SAMPLE {
            let mut n = (SAMPLE - self.sample.len()).min(text.len());
            while !text.is_char_boundary(n) {
                n -= 1;
            }
            self.sample.push_str(&text[..n]);
        }
        self.add(text.as_bytes())
    }

    fn start(&mut self, info: &Value) -> io::Result<()> {
        self.count = 0;
        self.bytes = 0;
        self.sample.clear();
        self.hash = Context::new(&SHA256);
        if let Some(file) = self.file.as_mut() {
            file.open.rewind()?;
            file.open.set_len(0)?;
        }
        let title = terminal::safe(switcher::title(info));
        let id = field(info, "id").ok_or_else(|| io::Error::other(PRIVATE))?;
        match self.format {
            Format::Structured => self.text(&format!(
                "{{\"info\":{},\"messages\":[",
                json!({"id":id,"title":title})
            )),
            Format::Markdown => self.text(&format!("# {title}\n\nSession: {id}\n")),
            Format::File => Ok(()),
            _ => self.text(&format!("{title}\nSession: {id}\n")),
        }
    }

    fn message(&mut self, source: &Value) -> io::Result<()> {
        let kind = field(source, "type").unwrap_or_default();
        let mut record = json!({"id":source["id"],"type":kind});
        let (role, body) = match kind {
            "user" => {
                let text = field(source, "text").unwrap_or_default();
                record["text"] = json!(text);
                ("User", text.to_owned())
            }
            "assistant" => {
                let mut content = Vec::new();
                let mut lines = Vec::new();
                for item in source["content"].as_array().into_iter().flatten() {
                    match field(item, "type") {
                        Some("text") => {
                            let text = field(item, "text").unwrap_or_default();
                            content.push(json!({"type":"text","text":text}));
                            lines.push(text.to_owned());
                        }
                        Some("tool") => {
                            let name = field(item, "name").unwrap_or("tool");
                            let state = &item["state"];
                            let status = field(state, "status").unwrap_or("unknown");
                            if let Some(summary) = crate::attachment::media_summary(item) {
                                lines.push(summary.clone());
                                content.push(json!({"type":"tool","name":name,"state":{"status":status,"output":summary}}));
                                continue;
                            }
                            let output = state["content"]
                                .as_array()
                                .into_iter()
                                .flatten()
                                .filter(|entry| entry["type"] == "text")
                                .filter_map(|entry| field(entry, "text"))
                                .collect::<Vec<_>>()
                                .join("\n");
                            let output = if output.is_empty() {
                                field(state, "output")
                                    .or_else(|| field(&state["error"], "message"))
                                    .unwrap_or_default()
                            } else {
                                &output
                            };
                            lines.push(format!("{name} · {status}\n{output}"));
                            content.push(json!({"type":"tool","name":name,"state":{"status":status,"output":output}}));
                        }
                        _ => {}
                    }
                }
                record["content"] = Value::Array(content);
                ("Assistant", lines.join("\n\n"))
            }
            "shell" => {
                let command = field(source, "command").unwrap_or_default();
                let output = field(&source["output"], "output").unwrap_or_default();
                record["command"] = json!(command);
                record["output"] = json!({"output":output});
                if let Some(exit) = source["exit"].as_i64() {
                    record["exit"] = json!(exit);
                }
                ("Shell", format!("$ {command}\n{output}"))
            }
            _ => return Ok(()),
        };
        if let Some(created) = source["time"]["created"].as_u64() {
            record["time"] = json!({"created":created});
        }
        if self.format == Format::Structured {
            if self.count != 0 {
                self.text(",")?;
            }
            self.text(&record.to_string())?;
        } else {
            if self.format == Format::Markdown {
                self.text(&format!("\n## {role}\n\n"))?;
            } else {
                self.text(&format!("\n{role}\n"))?;
            }
            self.text(&body)?;
            self.text("\n")?;
        }
        self.count += 1;
        Ok(())
    }
}

async fn linked(
    client: &Client,
    file: &FileRef,
    expected: Option<&str>,
) -> io::Result<(Vec<u8>, String)> {
    let changed = || io::Error::other(CHANGED);
    let too_large = || {
        io::Error::other(
            "This linked file exceeds 8 MiB. Open Files & artifacts to save it separately.",
        )
    };
    if let Some(digest) = &file.digest {
        if expected.is_some_and(|previous| previous != digest) {
            return Err(changed());
        }
        let bytes = crate::attachment::read(client, &file.session, digest).await?;
        if bytes.len() > LINK_LIMIT {
            return Err(too_large());
        }
        return Ok((bytes, digest.clone()));
    }
    let scope = Scope::Session(file.session.clone());
    let metadata = wire::read(
        client,
        "session.artifact.resolve",
        scope.clone(),
        json!({"params":{"sessionID":file.session,"path":file.path}}),
    )
    .await?;
    if field(&metadata, "ownerSessionID") != Some(file.session.as_str())
        || !metadata["actions"]
            .as_array()
            .is_some_and(|list| list.iter().any(|a| a == "download"))
    {
        return Err(changed());
    }
    let artifact = field(&metadata, "artifactID").ok_or_else(changed)?;
    let revision = field(&metadata, "revision").ok_or_else(changed)?;
    let current = format!("{artifact} · {revision}");
    if expected.is_some_and(|previous| previous != current) {
        return Err(changed());
    }
    let size = metadata["size"].as_u64().ok_or_else(changed)?;
    if size > LINK_LIMIT as u64 {
        return Err(too_large());
    }
    let mut bytes = Vec::with_capacity(size as usize);
    while bytes.len() < size as usize {
        let length = (size as usize - bytes.len()).min(1024 * 1024);
        let params = json!({"params":{"sessionID":file.session,"path":file.path,"artifactID":artifact,"expectedRevision":revision,"offset":bytes.len(),"length":length}});
        let result = wire::read_domain(
            client,
            "session.artifact.read",
            scope.clone(),
            wire::encode(params),
        )
        .await?;
        let chunk = files::bytes_field(result)
            .filter(|data| !data.is_empty() && data.len() <= length)
            .ok_or_else(changed)?;
        bytes.extend(chunk);
    }
    Ok((bytes, current))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{launch::Selection, terminal::Key, testing};

    #[test]
    fn inspect_text_overlay_is_opaque_and_read_only() {
        let size = (80, 24);
        let mut app = App::new(
            Location {
                directory: "/synthetic".into(),
                workspace_id: None,
            },
            Selection::Exact("ses_overlay".into()),
        );
        app.online = true;
        app.fresh = true;
        app.epoch = "epoch".into();
        app.transcript.info = json!({"id":"ses_overlay","location":{"directory":"/synthetic"}});
        app.draft.insert("keep this draft");
        let mut detail = Detail::new(&app, "share");
        let mut output = Output::new(Purpose::Review, Format::Preview).unwrap();
        output.text("行 00\n").unwrap();
        let ruler = "0123456789\n".repeat(SAMPLE.div_ceil(11));
        let end = "\n行 35";
        output
            .text(&ruler[..SAMPLE - output.bytes - end.len()])
            .unwrap();
        output.text(end).unwrap();
        output.text("\noutside the sample").unwrap();
        assert_eq!(output.sample.len(), SAMPLE);
        assert!(output.bytes > output.sample.len());
        detail.transfer.preview = Some(Preview {
            format: output.format,
            bytes: output.bytes,
            sample: output.sample,
            messages: output.count,
            digest: output.hash.finish().as_ref().try_into().unwrap(),
            revision: None,
        });
        let render = |detail: &Detail, app: &App| {
            testing::grid(&detail.frame(app, size, 0)).rows().join("\n")
        };
        assert!(matches!(
            detail.input(&mut app, Key::Down, size),
            Next::Stay
        ));
        let before = render(&detail, &app);
        assert!(before.contains("Inspect text") && before.contains("Clipboard"));
        assert!(matches!(
            detail.input(&mut app, Key::Enter, size),
            Next::Stay
        ));
        let open = render(&detail, &app);
        assert!(open.contains("行 00"));
        assert!(
            !open.contains("Clipboard") && !open.contains("Save locally"),
            "{open}"
        );
        assert!(matches!(detail.input(&mut app, Key::End, size), Next::Stay));
        let end = render(&detail, &app);
        assert!(end.contains("Preview shortened") && end.contains("行 35"));
        assert!(matches!(detail.input(&mut app, Key::Up, size), Next::Stay));
        assert_ne!(render(&detail, &app), end);
        assert!(matches!(
            detail.input(&mut app, Key::Escape, size),
            Next::Stay
        ));
        assert_eq!(render(&detail, &app), before);
        assert!(detail.transfer.pending.is_none() && detail.transfer.saved.is_none());
        assert_eq!(app.draft.text(), "keep this draft");
    }
}
