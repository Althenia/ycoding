use super::{
    Action, App, Command, Content, Detail, Do, Field, Modal, Next, Review, Row, Value, field,
    fingerprint, preferences::flag, switcher,
};
use crate::{actions, completion, drafting, files, fork, message_menu, navigate, terminal, wire};
use std::{io, path::Path};
use ycoding_client::Domain;

#[derive(Clone, Debug, PartialEq)]
pub(super) enum Intent {
    Folder(String),
    Use(String),
    Project(String, u64, char),
    Rename(String),
    Fork(Option<String>),
    CreateFork,
    Message(String),
    Jump(String),
    Context(String),
    Copy(String),
    CopyTable(String, usize),
    Undo(String),
    Older,
    Trigger(char),
    Mention(completion::Kind),
    Generate,
    Memory(usize),
    Predict,
    Accept(String),
    Restore(usize, String),
    Stash,
    Goal,
    EditRecovery(String),
    NewProject,
    Clipboard,
}

pub(super) struct State {
    folder: Option<(u64, String)>,
    loaded: Option<String>,
    paths: Vec<String>,
    message: Option<String>,
    point: Option<String>,
    version: Option<String>,
    pending: Option<actions::Op>,
    title: Option<String>,
    sources: [bool; 2],
    pub(super) criteria: terminal::Editor,
    waiting: Option<u64>,
    generated: Option<(String, String)>,
}

impl State {
    pub(super) fn new(app: &App, id: &str) -> Self {
        let message = (id == "message")
            .then(|| {
                app.navigation
                    .aligned
                    .clone()
                    .or_else(|| app.transcript.anchor.as_ref().map(|point| point.id.clone()))
            })
            .flatten();
        Self {
            folder: None,
            loaded: None,
            paths: Vec::new(),
            message,
            point: None,
            pending: None,
            version: matches!(id, "newfork" | "setgoal").then(|| version(app, id)),
            title: (id == "rename").then(|| switcher::title(app.session_info()).to_owned()),
            sources: [false; 2],
            criteria: Default::default(),
            waiting: None,
            generated: None,
        }
    }
    pub(super) fn back(&mut self) -> bool {
        self.message.take().is_some()
    }
}

fn version(app: &App, id: &str) -> String {
    if id == "setgoal" {
        return format!(
            "{}:{}",
            app.autonomy["revision"], app.autonomy["goalRequest"]["generation"]
        );
    }
    let latest = app.transcript.messages.last();
    format!(
        "{}:{}",
        latest.and_then(|m| field(m, "id")).unwrap_or_default(),
        app.session_info()["time"]["updated"]
    )
}

fn item(name: impl Into<String>, value: impl Into<String>, action: Intent) -> Row {
    Row::new(name, value, Do::Chat(action))
}
fn text(name: &str, detail: &Detail, placeholder: &str) -> Row {
    let value = detail.text.text();
    Row::new(
        name,
        if value.is_empty() {
            placeholder
        } else {
            &value
        },
        Do::Edit(Field::Text),
    )
}
fn project(detail: &Detail, app: &App) -> Content {
    let mut rows = Vec::new();
    if let Some(project) = app
        .inline_projects
        .as_deref()
        .and_then(|p| p.project_ref())
        .filter(|p| app.id.as_deref().and_then(|id| p.role(id)).is_some())
    {
        let route = match detail.id {
            "members" => 'm',
            "projectsettings" => 's',
            "remove" => 'D',
            _ => 'h',
        };
        let label = match route {
            'm' => "Manage members",
            's' => "Edit settings",
            'D' => "Review removal",
            _ => "Open overview",
        };
        let action = Intent::Project(project.id.clone(), project.revision, route);
        if route == 'D' {
            return Content::gate(
                detail.title(),
                format!(
                    "Remove {} ({})? The checkout and Session histories stay in place.",
                    project.name, project.id
                ),
                [
                    Row::new("Cancel", "Esc", Do::Back),
                    item(label, "Review", action),
                ],
            );
        }
        rows.push(
            item(label, &project.name, action)
                .describe(project.outcome.as_deref().unwrap_or("No outcome recorded.")),
        );
        match route {
            'm' => rows.extend(project.roster().map(|(role, member)| {
                Row::fact(&member.title, role).describe(format!(
                    "{} · {} · {}",
                    member.session,
                    member.state.word(),
                    member.directory
                ))
            })),
            's' => {
                rows.push(Row::fact(
                    "Parallel work",
                    project
                        .concurrency
                        .map_or_else(|| "Use default".into(), |n| n.to_string()),
                ));
                rows.push(Row::link("Remove project", "Review", "remove"));
            }
            _ => {
                rows.push(
                    Row::fact("Master", &project.master.title).describe(&project.master.session),
                );
                rows.push(Row::link(
                    "Members",
                    project.members.len().to_string(),
                    "members",
                ));
                rows.push(Row::go("projectsettings"));
            }
        }
    }
    let note = if rows.is_empty() {
        "Choose a Project"
    } else {
        "Current Project"
    };
    rows.push(
        Row::link("Projects", "Choose", "projects")
            .describe("Choose a project, then inspect its members or settings."),
    );
    if detail.id != "remove" {
        rows.push(Row::go("newproject"));
    }
    Content::new(note, rows)
}

fn message(detail: &Detail, app: &App) -> Content {
    let Some(id) = detail.chat.message.as_deref() else {
        let mut rows = app
            .transcript
            .messages
            .iter()
            .rev()
            .filter_map(|m| {
                let id = field(m, "id")?;
                let text = message_menu::content(app, id)?;
                Some(
                    item(
                        terminal::trim_cells(&text, 120),
                        field(m, "type").unwrap_or("Message"),
                        Intent::Message(id.to_owned()),
                    )
                    .describe(id),
                )
            })
            .collect::<Vec<_>>();
        if app.transcript.before.is_some() {
            rows.push(item("Load older history", "Read", Intent::Older));
        }
        let note = if rows.is_empty() {
            "No recorded messages in this window"
        } else {
            "Choose a message"
        };
        rows.push(Row::go("find"));
        return Content::new(note, rows);
    };
    let Some(text) = message_menu::content(app, id) else {
        return Content::new("Message not loaded", [Row::go("find")]);
    };
    let mut rows = vec![
        item("Copy answer", "Text", Intent::Copy(id.to_owned()))
            .describe(terminal::trim_cells(&text, 320)),
    ];
    if crate::message::table_copy_text(&text, 0).is_some() {
        rows.push(item(
            "Copy table",
            "TSV",
            Intent::CopyTable(id.to_owned(), 0),
        ));
    }
    if let Some(prompt) = app
        .transcript
        .messages
        .iter()
        .position(|m| m["id"] == id)
        .and_then(|index| {
            app.transcript.messages[..=index]
                .iter()
                .rev()
                .find(|m| m["type"] == "user")
        })
        .and_then(|m| field(m, "id"))
    {
        rows.push(item(
            "Fork here",
            "New session",
            Intent::Fork(Some(prompt.to_owned())),
        ));
        if crate::undo::target(app, prompt).is_some() {
            rows.push(item(
                "Revert to here",
                "Review",
                Intent::Undo(prompt.to_owned()),
            ));
        }
    }
    rows.push(item("Jump to turn", "Chat", Intent::Jump(id.to_owned())));
    rows.push(item(
        "Links, tables & images",
        "Inspect",
        Intent::Context(id.to_owned()),
    ));
    rows.push(Row::link("Export", "Save", "export"));
    Content::new(id, rows)
}

fn folders(detail: &Detail, app: &App) -> Content {
    let current = detail.text.text();
    let mut rows = vec![text("Folder", detail, "Enter a path").describe(
        "Edit the path or choose a subfolder. Nothing moves until you select Use current folder.",
    )];
    if let Some(path) = Path::new(&current)
        .parent()
        .and_then(Path::to_str)
        .filter(|s| !s.is_empty())
    {
        rows.push(item("../", "Parent", Intent::Folder(path.into())).describe(path));
    }
    if detail.chat.folder.is_some() {
        return Content::new("Loading folders…", rows);
    }
    if current == "~" || current.starts_with("~/") {
        rows.push(item("Open", "Check folder", Intent::Use(current.clone())));
    } else if detail.chat.loaded.as_ref() == Some(&current) {
        rows.push(
            item("Use current folder", "Select", Intent::Use(current.clone())).describe(
                "Open a new chat in this directory. The current Session stays where it is.",
            ),
        );
        rows.extend(detail.chat.paths.iter().map(|entry| {
            let name = entry
                .trim_end_matches(['/', '\\'])
                .rsplit(['/', '\\'])
                .next()
                .unwrap_or(entry);
            item(format!("{name}/"), "Folder", Intent::Folder(entry.clone())).describe(entry)
        }));
    } else {
        rows.push(item(
            "Read folder",
            "Retry",
            Intent::Folder(current.clone()),
        ));
    }
    Content::new(
        if app.online {
            current
        } else {
            "Offline · reconnect to check this directory".into()
        },
        rows,
    )
}

pub(super) fn content(detail: &Detail, app: &App) -> Content {
    let name = switcher::title(app.session_info());
    let stash = &app.navigation.stash.entries;
    let state = &detail.chat;
    if state.pending.is_some() {
        return Content::new(
            "Waiting for confirmation…",
            [Row::new("Return", "Esc", Do::Back)],
        );
    }
    match detail.id {
        "project"|"members"|"projectsettings"|"remove"=>project(detail,app),
        "newproject"=>Content::new("One Master Session coordinates the work.",[
            text("Name",detail,"Required"),Row::new("Outcome",state.criteria.text(),Do::Edit(Field::Criteria)),Row::link("Location",app.session_directory(),"location"),item("Create project","Choose Master",Intent::NewProject).describe("Choose an existing Master or a new Session in a directory, then create the Project."),
        ]),
        "location"=>{
            let directory=app.session_directory();
            let mut rows=vec![Row::link(directory,"Current",if app.id.is_some(){"focus"}else{"home"}),Row::link("Select folder","Browse","directory"),Row::link("Another machine","Choose","machines"),Row::link("Move session","Choose","move")];
            let mut known=std::collections::BTreeSet::new();
            for root in switcher::known_roots(app) {
                if let Some(path)=field(&root["location"],"directory").filter(|path|*path!=directory&&known.insert((*path).to_owned())) {
                    rows.push(item(path,"Browse",Intent::Folder(path.to_owned())));
                }
            }
            Content::new(directory,rows)
        }
        "directory"=>folders(detail,app),
        "manage"=>Content::new(name,[
            Row::link("Rename","Edit","rename"),Row::link("Fork from a message","Choose","fork"),Row::link("Share","Private","share"),Row::link("Move","Location","move"),Row::link("Export","Choose","export"),
            Row::new("Archive","Review",Do::Review(Review::Archive)).describe("Hide this Session from recents. Restore it from Archived sessions."),Row::link("Remove from workspace","Local","unlink"),Row::link("Delete permanently","Review","delete"),
        ]),
        "rename"=>Content::new("Only this session title changes.",[text("Title",detail,"Untitled Session"),item("Save title","Apply",Intent::Rename(detail.text.text())).describe(name)]),
        "fork"=>{
            let (options,choices)=fork::choices(app,fork::local_offset);
            let rows=options.into_iter().zip(choices).map(|(option,choice)|match choice {
                fork::Choice::Latest=>item("Latest reply","Current",Intent::Fork(None)),
                fork::Choice::Message(id,_)=>item(option.title,option.footer,Intent::Fork(Some(id.clone()))).describe(id),
                fork::Choice::Older=>item(option.title,"Read",Intent::Older),
            }).collect::<Vec<_>>();
            Content::new("Choose where the new conversation begins.",rows)
        }
        "newfork"=>{
            let point=state.point.as_deref().and_then(|id|app.transcript.find(id)).and_then(|m|field(m,"text")).unwrap_or(if state.point.is_none(){"Latest reply"}else{"Message no longer loaded"});
            Content::new("The original conversation stays available.",[text("Fork title",detail,"Automatic"),Row::fact("Starting point",point).describe(format!("{name} · {}",state.point.as_deref().unwrap_or("End of recorded history"))),Row::fact("Keep file context","Off").describe("A fork copies recorded history, not a separate set of working files."),item("Create fork","Confirm",Intent::CreateFork)])
        }
        "move"=>Content::new("Pick a destination for this thread.",[Row::fact(app.session_directory(),"Current"),Row::command("Choose destination","Workspace",Command::Move).describe("Review the available copies and explicitly choose one to move this Session."),Row::go("machines")]),
        "find"=>Content::new("Search the stored conversation.",[Row::command("Search messages","Find",Command::Find).describe("Type a query to include older pages. Esc closes the search without changing your draft."),Row::go("message")]),
        "message"=>message(detail,app),
        "editor"=>Content::new("Edit your next message.",[
            Row::new("Prompt","Draft",Do::Edit(Field::Draft)).describe(terminal::trim_cells(&app.draft.visible_cursor().0,300)),Row::link("Attach context","Files","attach"),item("Stash draft","Save",Intent::Stash),Row::link("Return to chat","Keep",if app.id.is_some(){"focus"}else{"home"}),Row::command("External editor","Open",Command::Editor),
        ]),
        "attach"=>Content::new("Only selected items go with the next message.",[
            item("Workspace files","Browse",Intent::Trigger('@')).describe("Search files in this workspace and choose one from the composer."),Row::link("Image","Preview","image"),Row::link("Artifact","Browse","artifacts"),Row::link("Mention","@","mention"),Row::link("Paste text","Editor","editor"),
        ]),
        "mention"=>{
            let mut rows=vec![item("Workspace files","@",Intent::Trigger('@')),item("Resources","#",Intent::Trigger('#')),item("Skills","$",Intent::Trigger('$')),item("Paste from clipboard","Text or image",Intent::Clipboard)];
            rows.extend(completion::catalog_for(completion::Mode::Mention,&app.agents,&app.skill_catalog).into_iter().map(|entry|item(entry.display,"Agent",Intent::Mention(entry.kind)).describe(entry.description)));
            Content::new("Files, agents and resources",rows)
        }
        "more"=>Content::new("More tools",[
            Row::link("Edit prompt","Open","editor"),Row::link("Attach","Files","attach"),Row::link("Generate prompt","Draft","prompt"),Row::link("Side chat","Open","side"),Row::link("Stashed drafts",stash.len().to_string(),"stash"),Row::link("Goal","Open","goal"),Row::link("Meeting actions","Open","meetmenu"),Row::link("Voice actions","Open","voicemenu"),
        ]),
        "prompt"|"suggest"=>{
            let suggest=detail.id=="suggest";
            let mut rows=Vec::new();
            if let Some((session,text))=&state.generated {
                rows.push(item(terminal::trim_cells(text,120),"Use draft",Intent::Accept(fingerprint(text.as_bytes()))).describe(format!("Generated for {session}. Insert without sending.")));
                rows.push(Row::fact("Review text","Open").describe(text));
            }
            if state.waiting.is_some(){return Content::new("Generating draft…",[Row::new("Return","Esc",Do::Back)]);}
            if suggest && let Some(id)=&app.id && let Some(value)=app.prediction.offer(id){rows.push(item(value,"Use draft",Intent::Accept(fingerprint(value.as_bytes()))));}
            rows.extend([text(if suggest{"Hint"}else{"Intent"},detail,if suggest{"Optional"}else{"Describe the task"}),item("Repository memory",flag(state.sources[0]),Intent::Memory(0)),item("Shared knowledge",flag(state.sources[1]),Intent::Memory(1)),if suggest{item("Suggest reply","Review",Intent::Predict)}else{item("Generate draft","Review",Intent::Generate)}]);
            if suggest {rows.push(Row::link("Generate another draft","Edit intent","prompt"));}
            Content::new(if app.id.is_some(){"Review the result before sending."}else{"Generate a draft in a new Session."},rows)
        }
        "stash"=>{
            let mut rows=stash.iter().enumerate().rev().filter_map(|(at,record)|{
                let text=field(&record["prompt"],"text")?;
                let time=record["timestamp"].as_f64().map_or_else(||"Saved".into(),|t|navigate::relative(t,super::super::epoch_millis()));
                Some(item(terminal::trim_cells(text,96),time,Intent::Restore(at,fingerprint(record.to_string().as_bytes()))).describe("Insert this text in your draft without sending it."))
            }).collect::<Vec<_>>();
            rows.push(item("Stash current draft","Save",Intent::Stash));
            if !stash.is_empty(){rows.push(Row::command("Manage stashed drafts","Choose",Command::StashList));}
            Content::new(if stash.is_empty(){"No stashed drafts"}else{"Restore to the composer before sending."},rows)
        }
        "btw"=>{
            let mut rows=vec![Row::link("Side chats","Open","side"),Row::command("New side chat","Choose model",Command::Btw)];
            if drafting::side_chat(app){rows.push(Row::command("Send to parent","Review",Command::BtwSend));}
            Content::new("Private to this thread",rows)
        }
        "retry"=>{
            let mut rows=Vec::new();
            if app.can_retry_send() && let Some(receipt)=&app.receipt {rows.push(Row::command("Retry submission","Retry",Command::RetrySend).key(format!("{}:{:?}:{}",receipt.id,receipt.state,receipt.epoch)));}
            if let Some(receipt)=app.receipt.as_ref().filter(|r|app.send_refused(r) && r.admitted.is_none()){rows.push(item("Return to composer","Edit",Intent::EditRecovery(receipt.id.clone())));}
            if app.has_send_recovery(){rows.push(Row::link("Discard local draft","Review","discard"));}
            rows.push(Row::go("pending"));
            if crate::browse::failed(app){rows.push(Row::command("Retry older history","Read",Command::RetryHistory));}
            let note=if app.has_send_recovery(){app.send_error.as_deref().unwrap_or("Waiting for the most recent acknowledgement.")}else{"No submission needs recovery."};
            Content::new(note,rows)
        }
        "setgoal"=>Content::new("Define an observable finish condition.",[text("Goal",detail,"Outcome"),Row::new("Success criteria",state.criteria.text(),Do::Edit(Field::Criteria)),item("Save goal","Apply",Intent::Goal),Row::go("goal")]),
        _=>unreachable!(),
    }
}

fn current_user(app: &App, id: &str) -> Option<String> {
    let message = app.transcript.find(id)?;
    if message["type"] != "user"
        || field(message, "sessionID").is_some_and(|owner| Some(owner) != app.id.as_deref())
    {
        return None;
    }
    field(message, "text").map(str::to_owned)
}

impl Detail {
    pub(super) fn folder_read(&mut self, app: &App) -> Action {
        self.chat.folder = None;
        self.chat.loaded = None;
        self.chat.paths.clear();
        if !app.online || !self.origin.current(app) {
            self.fail("Reconnect to read this folder.");
            return Action::None;
        }
        let value = self.text.text();
        if value.trim().is_empty() || value.chars().any(char::is_control) {
            self.fail("Enter a directory.");
            return Action::None;
        }
        if value == "~" || value.starts_with("~/") {
            self.fail("Use an absolute path to browse folders, or select Open to resolve the home directory.");
            return Action::None;
        }
        let path = super::super::folder_path(&value, app.session_directory(), None);
        if !Path::new(&path).is_absolute() {
            self.fail("Choose an absolute folder on this machine.");
            return Action::None;
        }
        self.text.replace(&path);
        let (serial, op) = files::list_directory(&path);
        self.chat.folder = Some((serial, path));
        self.reset();
        Action::Files(op)
    }

    fn rejected(&mut self, reason: impl Into<String>) -> Next {
        self.fail(reason);
        Next::Stay
    }

    pub(super) fn chat_action(&mut self, app: &mut App, intent: Intent) -> Next {
        if !self.origin.current(app) {
            return self.rejected("The Session or machine changed. Open this page again.");
        }
        match intent {
            Intent::Folder(path) if self.id == "directory" => {
                self.text.replace(&path);
                return Next::dispatch(self.folder_read(app));
            }
            Intent::Use(path) => {
                if !app.online
                    || path != self.text.text()
                    || self.chat.loaded.as_ref() != Some(&path)
                        && path != "~"
                        && !path.starts_with("~/")
                {
                    return self.rejected("Read this folder again before opening it.");
                }
                return Next::dispatch(Action::Folder(path));
            }
            Intent::Message(id) => {
                if app.transcript.find(&id).is_none() {
                    return self.rejected("The selected message is no longer loaded.");
                }
                self.chat.message = Some(id);
                self.reset();
            }
            Intent::Memory(index) => {
                if let Some(selected) = self.chat.sources.get_mut(index) {
                    *selected = !*selected;
                }
            }
            Intent::Older => {
                if app.online && app.fresh && !app.paging && app.transcript.before.is_some() {
                    return Next::dispatch(Action::Older);
                }
                return self.rejected("No older messages available. Check the connection.");
            }
            Intent::Copy(id) => {
                if let Some(value) = message_menu::content(app, &id) {
                    return Next::dispatch(Action::Copy(value));
                } else {
                    return self.rejected("Message no longer loaded.");
                }
            }
            Intent::CopyTable(id, index) => {
                let Some((tsv, _)) = message_menu::content(app, &id)
                    .and_then(|s| crate::message::table_copy_text(&s, index))
                else {
                    return self.rejected("This table is no longer loaded.");
                };
                return Next::dispatch(Action::Copy(tsv));
            }
            Intent::Rename(_) | Intent::Goal | Intent::CreateFork => {
                if self.chat.pending.is_some() {
                    return Next::Stay;
                }
                if !app.can_write() {
                    return self.rejected("Wait for the active connection and pending changes.");
                }
                if app.id.is_some()
                    && let Err(reason) = self.origin.verified(app)
                {
                    return self.rejected(reason);
                }
                let value = self.text.text();
                let value = value.trim();
                if matches!(intent, Intent::CreateFork | Intent::Rename(_))
                    && (value.chars().count() > 120 || value.chars().any(char::is_control))
                {
                    return self.rejected("Use one line of at most 120 characters.");
                }
                let op = match intent {
                    Intent::Rename(_) => {
                        if value.is_empty() {
                            return self.rejected("Enter a Session title.");
                        }
                        let current = switcher::title(app.session_info());
                        if self.chat.title.as_deref() != Some(current) {
                            return self
                                .rejected("The Session title changed. Reopen Rename session.");
                        }
                        if value == current {
                            self.notice = Some(("Title unchanged".into(), false));
                            return Next::Stay;
                        }
                        actions::Op::Rename(value.to_owned())
                    }
                    Intent::Goal => {
                        if value.is_empty() {
                            return self.rejected("Enter a goal first.");
                        }
                        let criteria = self.chat.criteria.text();
                        let objective = if criteria.trim().is_empty() {
                            value.to_owned()
                        } else {
                            format!("{value}\n\nSuccess criteria: {}", criteria.trim())
                        };
                        if app.id.is_none() {
                            let next = actions::start_landing_goal(app, objective);
                            return Next::dispatch(app.act(next));
                        }
                        if app.autonomy.is_null() {
                            self.fail("Loading the current goal. Review it before saving.");
                            return Next::dispatch(Action::Autonomy);
                        }
                        if self.chat.version.as_ref() != Some(&version(app, self.id)) {
                            return self.rejected("The goal changed. Reopen it before editing.");
                        }
                        if super::actions_goal(app) == Some(objective.as_str()) {
                            return self.rejected("This goal is already set.");
                        }
                        actions::Op::Goal(objective)
                    }
                    Intent::CreateFork => {
                        if self.chat.version.as_ref() != Some(&version(app, self.id))
                            || app.actions.fork.is_some()
                        {
                            return self.rejected("The fork point changed. Choose it again.");
                        }
                        let point = self.chat.point.clone();
                        let text = point.as_deref().and_then(|id| current_user(app, id));
                        if point.is_some() && text.is_none() {
                            return self.rejected("The selected prompt is no longer loaded.");
                        }
                        if !value.is_empty() {
                            actions::Op::NamedFork(point, text, value.to_owned())
                        } else {
                            actions::Op::Fork(point, text)
                        }
                    }
                    _ => unreachable!(),
                };
                self.chat.pending = Some(op.clone());
                self.reset();
                return Next::dispatch(Action::Act(op));
            }
            Intent::Generate | Intent::Predict => {
                if self.chat.waiting.is_some() {
                    return Next::Stay;
                }
                if !app.can_write() {
                    return self.rejected("Reconnect and wait for the current Session.");
                }
                if app.id.is_some()
                    && let Err(error) = self.origin.verified(app)
                {
                    return self.rejected(error);
                }
                let input = self.text.text().trim().to_owned();
                let purpose = if intent == Intent::Predict {
                    let Some(id) = &app.id else {
                        return Next::Choose;
                    };
                    drafting::Purpose::Suggest(id.clone(), (!input.is_empty()).then_some(input))
                } else {
                    if input.is_empty() {
                        return self.rejected("Describe the task first.");
                    }
                    drafting::Purpose::Generate(app.id.clone(), input)
                };
                let memory = ["repository", "knowledge"]
                    .into_iter()
                    .zip(self.chat.sources)
                    .filter_map(|(source, on)| on.then_some(source))
                    .collect();
                let mut next = drafting::confirm(app, purpose, "start", memory);
                if let drafting::Next::Op(drafting::Op::Generate { review, .. }) = &mut next {
                    use std::sync::atomic::{AtomicU64, Ordering};
                    static SERIAL: AtomicU64 = AtomicU64::new(0);
                    let serial = SERIAL.fetch_add(1, Ordering::Relaxed) + 1;
                    *review = Some(serial);
                    self.chat.waiting = Some(serial);
                }
                self.reset();
                return Next::dispatch(app.drafted(next));
            }
            Intent::Accept(ref token) => {
                if self
                    .chat
                    .generated
                    .as_ref()
                    .is_some_and(|(_, text)| fingerprint(text.as_bytes()) == *token)
                {
                    return Next::Use(Do::Chat(intent));
                }
                if app
                    .id
                    .as_ref()
                    .and_then(|id| app.prediction.offer(id))
                    .is_none_or(|text| fingerprint(text.as_bytes()) != *token)
                {
                    return self.rejected("This suggestion changed. Select it again.");
                }
                return Next::Use(Do::Chat(intent));
            }
            Intent::Stash => {
                if app.draft.has_attachments()
                    || !app.draft.references().is_empty()
                    || !app.draft.completed_agents().is_empty()
                    || !app.draft.completed_skills().is_empty()
                {
                    return self.rejected("Stashed drafts hold text only. The attached context is still in your draft.");
                }
                if app.draft.text().is_empty() {
                    return self.rejected("The draft is empty.");
                }
                let next = app.run(Command::Stash);
                if app.draft.text().is_empty() {
                    self.notice = Some(("Draft stashed".into(), false));
                }
                return Next::dispatch(next);
            }
            Intent::NewProject => {
                if self.text.text().trim().is_empty() {
                    return self.rejected("Enter a Project name first.");
                }
                if let Err(reason) = crate::projects::parse_outcome(&self.chat.criteria.text()) {
                    return self.rejected(reason);
                }
                return Next::Use(Do::Chat(intent));
            }
            Intent::EditRecovery(ref id) => {
                if !app.can_write() || !app.draft.text().is_empty() || app.draft.has_attachments() {
                    return self.rejected("Save your current draft before editing this one.");
                }
                if app
                    .receipt
                    .as_ref()
                    .is_none_or(|r| r.id != *id || !app.send_refused(r) || r.admitted.is_some())
                    || app.transcript.pending(id).is_some()
                    || app.transcript.find(id).is_some()
                {
                    return self.rejected("This submission changed. Review Pending prompts.");
                }
                if let Some(upload) = app.upload.take()
                    && let Some(job) = upload.job
                {
                    job.abort();
                }
                if let Some(receipt) = app.receipt.take() {
                    app.draft = receipt.prompt.editor;
                }
                app.send_error = None;
                app.send_retry_at = None;
                app.send_retries = 0;
                app.promote_outbox();
                return Next::Open("editor");
            }
            other => return Next::Use(Do::Chat(other)),
        }
        Next::Stay
    }
}

impl App {
    pub(crate) fn settle_folder(&mut self, serial: u64, result: io::Result<Domain>) {
        let Modal::Tool(page) = &self.modal else {
            return;
        };
        let Some(detail) = page
            .detail
            .as_deref()
            .filter(|detail| detail.id == "directory" && detail.origin.current(self))
        else {
            return;
        };
        if detail
            .chat
            .folder
            .as_ref()
            .is_none_or(|(expected, _)| *expected != serial)
        {
            return;
        }
        let Modal::Tool(page) = &mut self.modal else {
            return;
        };
        let Some(detail) = page.detail.as_deref_mut() else {
            return;
        };
        let Some((_, path)) = detail.chat.folder.take() else {
            return;
        };
        if detail.previous.as_ref().unwrap_or(&detail.text).text() != path {
            return;
        }
        match result.and_then(wire::decode) {
            Ok(value) => {
                let Some(entries) = value["data"].as_array() else {
                    detail.fail("The runtime did not return a folder listing.");
                    return;
                };
                let mut paths = entries
                    .iter()
                    .filter(|entry| entry["type"] == "directory")
                    .filter_map(|entry| {
                        let child = Path::new(field(entry, "path")?);
                        if child.components().count() != 1
                            || !matches!(
                                child.components().next(),
                                Some(std::path::Component::Normal(_))
                            )
                        {
                            return None;
                        }
                        let path = Path::new(&path).join(child);
                        let path = path.to_str()?.trim_end_matches(['/', '\\']).to_owned();
                        (!path.chars().any(char::is_control)).then_some(path)
                    })
                    .collect::<Vec<_>>();
                paths.sort();
                paths.dedup();
                detail.chat.paths = paths;
                detail.chat.loaded = Some(path);
            }
            Err(reason) => detail.fail(format!("Could not read folder: {reason}")),
        }
    }

    pub(crate) fn generated_draft(&mut self, serial: u64, result: Result<(String, Value), String>) {
        let Modal::Tool(page) = &self.modal else {
            return;
        };
        let Some(detail) = page
            .detail
            .as_deref()
            .filter(|d| d.chat.waiting == Some(serial) && d.origin.current(self))
        else {
            return;
        };
        if detail.id != "prompt" {
            return;
        }
        let Modal::Tool(page) = &mut self.modal else {
            return;
        };
        let Some(detail) = page.detail.as_deref_mut() else {
            return;
        };
        detail.chat.waiting = None;
        detail.reset();
        match result {
            Err(reason) => detail.fail(reason),
            Ok((id, result))
                if self.id.as_ref().is_none_or(|owner| *owner == id)
                    && result["status"] == "generated" =>
            {
                let Some(text) = field(&result, "text").filter(|text| !text.trim().is_empty())
                else {
                    detail.fail("The response did not include a draft.");
                    return;
                };
                detail.chat.generated = Some((id, text.to_owned()));
                detail.notice = Some(("Review the draft before using it.".into(), false));
            }
            _ => detail.fail("No draft was generated for this Session."),
        }
    }

    pub(crate) fn detail_action_settled(
        &mut self,
        id: &str,
        op: &actions::Op,
        result: &Result<Value, String>,
    ) {
        let Modal::Tool(page) = &self.modal else {
            return;
        };
        let Some(detail) = page.detail.as_deref() else {
            return;
        };
        if detail.chat.pending.as_ref() != Some(op)
            || detail.origin.session.as_deref() != Some(id)
            || !detail.origin.current(self)
        {
            return;
        }
        let Modal::Tool(page) = &mut self.modal else {
            return;
        };
        let Some(detail) = page.detail.as_deref_mut() else {
            return;
        };
        detail.chat.pending = None;
        detail.reset();
        if let Err(reason) = result {
            if matches!(op, actions::Op::Fork(..) | actions::Op::NamedFork(..)) {
                detail.chat.version = None;
            }
            detail.fail(reason);
        } else {
            if let actions::Op::Rename(title) = op {
                detail.chat.title = Some(title.clone());
            }
            detail.notice = Some((
                match op {
                    actions::Op::Rename(_) => "Session renamed",
                    actions::Op::Goal(_) => "Goal accepted",
                    _ => "Fork created",
                }
                .into(),
                false,
            ));
        }
    }

    pub(super) fn chat_intent(&mut self, intent: Intent, size: (usize, usize)) -> Action {
        let Modal::Tool(page) = &self.modal else {
            return Action::None;
        };
        let Some(detail) = page
            .detail
            .as_deref()
            .filter(|detail| detail.origin.current(self))
        else {
            return Action::None;
        };
        let context = matches!(intent, Intent::Context(_));
        match intent {
            Intent::Project(id, revision, view) => {
                let Ok(session) = detail.origin.verified(self).map(str::to_owned) else {
                    self.status("Reconnect and reload the Project first", true);
                    return Action::None;
                };
                if self
                    .inline_projects
                    .as_ref()
                    .and_then(|p| p.project_ref())
                    .is_none_or(|p| {
                        p.id != id || p.revision != revision || p.role(&session).is_none()
                    })
                {
                    self.status("Project membership changed. Choose a Project again.", true);
                    return Action::None;
                }
                self.remember_page();
                crate::browse::project_view(
                    self,
                    crate::browse::Owner {
                        session,
                        project: id,
                    },
                    view,
                    Some(revision),
                );
                return Action::Projects;
            }
            Intent::NewProject => {
                let name = detail.text.text().trim().to_owned();
                let outcome = detail.chat.criteria.text();
                self.remember_page();
                let action = self.run(Command::Projects);
                if let Modal::Projects(projects) = &mut self.modal {
                    projects.start_new();
                    projects.form.editing = None;
                    projects.draft.name = name;
                    projects.draft.outcome = outcome;
                    projects.draft.directory = self.location.directory.clone();
                    let rows = projects.rows();
                    projects.form.focus(&rows, "source");
                }
                return action;
            }
            Intent::Folder(path) => {
                self.remember_page();
                let mut next = Detail::new(self, "directory");
                next.text.replace(&path);
                let action = next.folder_read(self);
                let mut page = super::Page::open(super::Kind::Destination("directory"));
                page.detail = Some(Box::new(next));
                self.modal = Modal::Tool(Box::new(page));
                return action;
            }
            Intent::Fork(point) => {
                if let Some(ref id) = point
                    && current_user(self, id).is_none()
                {
                    self.status("Choose a recorded prompt.", true);
                    return Action::None;
                }
                let action = self.show_destination("newfork");
                if let Modal::Tool(page) = &mut self.modal
                    && let Some(detail) = page.detail.as_deref_mut()
                    && detail.id == "newfork"
                {
                    detail.chat.point = point;
                }
                return action;
            }
            Intent::Undo(id) => {
                if detail.origin.verified(self).is_err() {
                    self.status("Wait for the Session to reconnect.", true);
                    return Action::None;
                }
                let Some(text) = current_user(self, &id) else {
                    self.status("Choose a recorded prompt.", true);
                    return Action::None;
                };
                self.remember_page();
                let next = crate::undo::open(self, id, text);
                return self.act(next);
            }
            Intent::Jump(id) | Intent::Context(id) => {
                if self.transcript.find(&id).is_none() {
                    self.status("Message no longer loaded", true);
                    return Action::None;
                }
                let action = self.show_destination("focus");
                navigate::hold(self);
                navigate::jumped_from_view(self);
                crate::browse::align(self, id.clone(), 0);
                if context {
                    let context = message_menu::Context::message(&crate::view::rendered_message(
                        self, size, &id,
                    ));
                    let menu = message_menu::Menu {
                        id,
                        context,
                        at: (4, 2),
                        selected: 0,
                    };
                    self.open_message_menu(Some(menu), size);
                }
                return action;
            }
            Intent::Clipboard => {
                self.show_destination(if self.id.is_some() { "focus" } else { "home" });
                self.sheets.composing = true;
                return self.read_clipboard();
            }
            Intent::Trigger(_) | Intent::Mention(_) => {
                let mut draft = self.draft.clone();
                draft.clear_selection();
                let (text, cursor) = draft.visible_cursor();
                if text[..cursor]
                    .chars()
                    .next_back()
                    .is_some_and(|c| !c.is_whitespace())
                {
                    draft.insert(" ");
                }
                let before = draft.text();
                match intent {
                    Intent::Trigger(c) => draft.insert(&c.to_string()),
                    Intent::Mention(kind) => {
                        if !completion::catalog_for(
                            completion::Mode::Mention,
                            &self.agents,
                            &self.skill_catalog,
                        )
                        .iter()
                        .any(|entry| entry.kind == kind)
                        {
                            self.status("Choose an available mention.", true);
                            return Action::None;
                        }
                        draft.complete(draft.visible_cursor().1, &kind, false);
                    }
                    _ => unreachable!(),
                }
                if draft.text() == before {
                    self.status("The draft is too long. Nothing was added.", true);
                    return Action::None;
                }
                self.show_destination(if self.id.is_some() { "focus" } else { "home" });
                self.draft = draft;
                self.sheets.composing = true;
                self.sync_slash(true);
            }
            Intent::Restore(..) | Intent::Accept(_) => {
                let data = match intent {
                    Intent::Restore(at, token) => self
                        .navigation
                        .stash
                        .entries
                        .get(at)
                        .filter(|entry| fingerprint(entry.to_string().as_bytes()) == token)
                        .and_then(|entry| field(&entry["prompt"], "text"))
                        .map(|text| (None, text.to_owned())),
                    Intent::Accept(token) => detail
                        .chat
                        .generated
                        .as_ref()
                        .filter(|(_, text)| fingerprint(text.as_bytes()) == token)
                        .map(|(owner, text)| (Some(owner.clone()), text.clone()))
                        .or_else(|| {
                            self.id
                                .as_ref()
                                .and_then(|id| self.prediction.offer(id))
                                .filter(|text| fingerprint(text.as_bytes()) == token)
                                .map(|text| (None, text.to_owned()))
                        }),
                    _ => None,
                };
                let Some((session, text)) = data else {
                    self.status("This draft changed. Select it again.", true);
                    return Action::None;
                };
                if let Some(id) = session
                    && self.id.is_none()
                {
                    if text.len() > 65_536 || switcher::suppressed(self, &id) {
                        self.status("Cannot open the generated draft here.", true);
                        return Action::None;
                    }
                    self.actions.carry = Some((id.clone(), Some(text)));
                    return Action::Switch(id);
                }
                let mut draft = self.draft.clone();
                draft.clear_selection();
                let before = draft.text();
                draft.insert(&text);
                if draft.text() == before {
                    self.status("The draft is too long. Nothing was added.", true);
                    return Action::None;
                }
                self.draft = draft;
                return self.show_destination("editor");
            }
            _ => {}
        }
        Action::None
    }
}
