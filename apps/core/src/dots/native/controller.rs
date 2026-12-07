use super::{Channel, Error, NativeFuture, RootSnapshot, Waiting};
use crate::{
    resources::config::capabilities::ConfigCapabilities,
    session::key,
    tools::registry::controller::{Arguments, Entry, Kind, Parameter, Registry},
};
use std::ops::Bound;
use ycoding_ai::llm::ToolDefinition;
use ycoding_schema::{JsonValue, LosslessString, ObjectEncoder, session};
use ycoding_store::session::SessionTable;

const PAGE_SIZE: usize = 25;
const SCAN_SIZE: usize = 64;
const ID_LIMIT: u32 = 256;
const DIRECTORY_LIMIT: u32 = 4096;
const TITLE_LIMIT: u32 = 240;
const SESSION: Parameter = text("sessionID", ID_LIMIT, true);
const REQUEST: Parameter = text("requestID", ID_LIMIT, true);

struct NativeController(Channel);

const TOOLS: Registry<NativeController, Error> = Registry::new(&[
    Entry {
        name: "session_list",
        description: "List eligible root Sessions across projects. Pass nextCursor as after for the next page.",
        parameters: &[text("after", ID_LIMIT, false)],
        call: NativeController::list,
    },
    Entry {
        name: "session_inspect",
        description: "Read an eligible root Session's location, activity and pending approval or input categories.",
        parameters: &[SESSION],
        call: NativeController::inspect,
    },
    Entry {
        name: "session_create",
        description: "Create a root Session in a recorded project directory. Reuse requestID only when retrying the same creation on this channel.",
        parameters: &[
            REQUEST,
            text("directory", DIRECTORY_LIMIT, true),
            text("title", TITLE_LIMIT, false),
        ],
        call: NativeController::create,
    },
    Entry {
        name: "session_prompt",
        description: "Admit a prompt to an eligible root Session under its normal policy. Returns an admission ID, not work completion. Reuse requestID only to retry the same prompt for that Session on this channel.",
        parameters: &[
            SESSION,
            REQUEST,
            text("text", 32_768, true),
            Parameter {
                name: "delivery",
                required: false,
                kind: Kind::Choice(&["steer", "queue"]),
            },
        ],
        call: NativeController::prompt,
    },
    Entry {
        name: "session_interrupt",
        description: "Request interruption of an eligible root Session's current execution.",
        parameters: &[SESSION],
        call: NativeController::interrupt,
    },
]);

impl Channel {
    pub fn controller_tools(&self) -> Result<Vec<ToolDefinition>, Error> {
        Ok(TOOLS.definitions(&self.controller_policy()?))
    }

    pub async fn invoke_controller_tool(
        &self,
        name: &str,
        arguments: JsonValue,
    ) -> Result<JsonValue, Error> {
        let policy = self.controller_policy()?;
        TOOLS
            .invoke(
                &NativeController(self.clone()),
                name,
                &arguments,
                &policy,
                Error::InvalidInput,
            )
            .await
    }

    fn controller_policy(&self) -> Result<ConfigCapabilities, Error> {
        let gate = self.validate(None)?;
        let global = gate.global.snapshot().map_err(|_| Error::Unavailable)?;
        self.validate(None)?;
        Ok(global.capabilities)
    }
}

impl NativeController {
    fn list<'a>(&'a self, arguments: Arguments<'a>) -> NativeFuture<'a, JsonValue> {
        Box::pin(async move {
            let anchor = arguments.text("after").map(session_id).transpose()?;
            let snapshot = self
                .0
                .host()
                .0
                .options
                .client
                .snapshot()
                .map_err(|_| Error::Unavailable)?;
            let mut start = anchor.as_ref().map(|id| key(id.as_lossless()));
            let mut sessions = Vec::with_capacity(PAGE_SIZE);
            let mut last = None;
            let next = 'pages: loop {
                let rows = snapshot
                    .scan::<SessionTable>(
                        start.as_deref().map_or(Bound::Unbounded, Bound::Excluded),
                        Bound::Unbounded,
                        SCAN_SIZE,
                    )
                    .map_err(|_| Error::Unavailable)?;
                let end = rows.len() < SCAN_SIZE;
                start = rows.last().map(|row| key(&row.id));
                for row in rows {
                    if row.parent_id.as_ref().is_some_and(|id| !id.is_empty())
                        || row.time_archived.is_some()
                    {
                        continue;
                    }
                    let Some(id) = row.id.as_str().and_then(|value| session_id(value).ok()) else {
                        continue;
                    };
                    let Ok(session) = self.0.session(&id) else {
                        continue;
                    };
                    if sessions.len() == PAGE_SIZE {
                        break 'pages last;
                    }
                    sessions.push(session_record(&session).finish());
                    last = Some(id);
                }
                if end {
                    break None;
                }
                crate::exec::yield_now().await;
                self.0.validate(None)?;
            };
            self.0.validate(None)?;
            Ok(ObjectEncoder::new()
                .field("sessions", &sessions)
                .optional("nextCursor", &next)
                .finish())
        })
    }

    fn inspect<'a>(&'a self, arguments: Arguments<'a>) -> NativeFuture<'a, JsonValue> {
        Box::pin(async move {
            let id = session_id(required(&arguments, "sessionID")?)?;
            let snapshot = self.0.get_root(&id).await?.ok_or(Error::Unavailable)?;
            Ok(status(&snapshot))
        })
    }

    fn create<'a>(&'a self, arguments: Arguments<'a>) -> NativeFuture<'a, JsonValue> {
        Box::pin(async move {
            let directory = required(&arguments, "directory")?;
            if !crate::cca::policy::is_absolute(directory)
                || !bounded_identifier(directory, DIRECTORY_LIMIT)
            {
                return Err(Error::InvalidInput);
            }
            let snapshot = self
                .0
                .create_root(
                    required(&arguments, "requestID")?,
                    directory,
                    arguments.text("title"),
                    None,
                )
                .await?;
            Ok(status(&snapshot))
        })
    }

    fn prompt<'a>(&'a self, arguments: Arguments<'a>) -> NativeFuture<'a, JsonValue> {
        Box::pin(async move {
            let id = session_id(required(&arguments, "sessionID")?)?;
            let message = self
                .0
                .prompt(
                    &id,
                    required(&arguments, "requestID")?,
                    required(&arguments, "text")?,
                    arguments.text("delivery").unwrap_or("steer"),
                    None,
                )
                .await?;
            Ok(ObjectEncoder::new()
                .field("sessionID", &id)
                .field("messageID", &message)
                .finish())
        })
    }

    fn interrupt<'a>(&'a self, arguments: Arguments<'a>) -> NativeFuture<'a, JsonValue> {
        Box::pin(async move {
            let id = session_id(required(&arguments, "sessionID")?)?;
            self.0.interrupt(&id).await?;
            Ok(ObjectEncoder::new().field("sessionID", &id).finish())
        })
    }
}

const fn text(name: &'static str, max: u32, required: bool) -> Parameter {
    Parameter {
        name,
        required,
        kind: Kind::Text { max },
    }
}

fn required<'a>(arguments: &'a Arguments<'_>, name: &str) -> Result<&'a str, Error> {
    arguments.text(name).ok_or(Error::InvalidInput)
}

fn session_id(value: &str) -> Result<session::Id, Error> {
    if !bounded_identifier(value, ID_LIMIT) {
        return Err(Error::InvalidInput);
    }
    session::Id::new(value).map_err(|_| Error::InvalidInput)
}

fn bounded_identifier(value: &str, limit: u32) -> bool {
    !value.is_empty() && value.len() <= limit as usize && !value.chars().any(char::is_control)
}

fn session_record(session: &session::Info) -> ObjectEncoder {
    let title: String =
        char::decode_utf16(session.title.code_units().take(2 * TITLE_LIMIT as usize))
            .map(|ch| ch.unwrap_or(char::REPLACEMENT_CHARACTER))
            .filter(|ch| !ch.is_control())
            .take(TITLE_LIMIT as usize)
            .collect();
    let directory = session
        .location
        .directory
        .as_lossless()
        .as_str()
        .filter(|value| bounded_identifier(value, DIRECTORY_LIMIT))
        .map(LosslessString::from);
    let project = session
        .project_id
        .as_lossless()
        .as_str()
        .filter(|value| bounded_identifier(value, ID_LIMIT))
        .map(LosslessString::from);
    ObjectEncoder::new()
        .field("sessionID", &session.id)
        .optional("projectID", &project)
        .optional("directory", &directory)
        .field("title", title.as_str())
        .field("updated", &session.time.updated)
}

fn status(snapshot: &RootSnapshot) -> JsonValue {
    let waiting = snapshot
        .waiting
        .iter()
        .map(|waiting| match waiting {
            Waiting::Approval => LosslessString::from("approval"),
            Waiting::UserInput => LosslessString::from("userInput"),
        })
        .collect::<Vec<_>>();
    session_record(&snapshot.session)
        .field("active", &snapshot.active)
        .field("waiting", &waiting)
        .finish()
}
