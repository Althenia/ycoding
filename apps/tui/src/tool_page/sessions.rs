use super::{Act, Block, Cursor, buttons, item, safe};
use crate::{
    palette::Command,
    session::App,
    switcher::{self, Op},
    terminal::Key,
    wire::field,
};
use serde_json::Value;

fn folder(session: &Value) -> String {
    field(&session["location"], "directory").map_or_else(|| "folder not reported".into(), safe)
}

pub(super) fn location(app: &App) -> Vec<Block> {
    let current = safe(&app.location.directory);
    let mut folders = vec![app.location.directory.clone()];
    for session in switcher::known_roots(app) {
        if let Some(directory) = field(&session["location"], "directory")
            && !folders.iter().any(|known| known.as_str() == directory)
        {
            folders.push(directory.to_owned());
        }
    }
    let mut blocks = vec![
        Block::Head("CURRENT WORKSPACE".into()),
        Block::Text(current),
        Block::Gap,
    ];
    for (index, directory) in folders.iter().enumerate() {
        blocks.push(Block::Item {
            title: safe(directory),
            detail: "This machine".into(),
            mark: index == 0,
            act: Act::Run(Command::Cd),
        });
    }
    blocks.push(Block::Gap);
    blocks.push(buttons([
        ("Add folder", Act::Run(Command::Workspaces)),
        ("New chat", Act::Run(Command::New)),
        ("New project", Act::Run(Command::Projects)),
    ]));
    blocks
}

pub(super) fn manage(app: &App) -> Vec<Block> {
    let Some(id) = app.id.clone() else {
        return vec![
            Block::Soft("No session is open.".into()),
            buttons([("Session library", Act::Run(Command::Sessions))]),
        ];
    };
    vec![
        Block::Soft("Title".into()),
        Block::Text(safe(switcher::title(&app.transcript.info))),
        Block::Gap,
        item(
            "Move to",
            folder(&app.transcript.info),
            Act::Run(Command::Move),
        ),
        Block::Gap,
        buttons([
            ("Save changes", Act::Run(Command::Rename)),
            ("Fork", Act::Run(Command::Fork)),
            ("Archive", Act::Manage(Op::Archive(id.clone()))),
            (
                "Remove from workspace",
                Act::Manage(Op::RemoveWorkspace(id)),
            ),
        ]),
        buttons([
            ("Session library", Act::Run(Command::Sessions)),
            ("Restore changes", Act::Run(Command::Undo)),
            ("Open conversation", Act::Close),
        ]),
    ]
}

pub(super) fn side_chats(app: &App, cursor: &Cursor) -> Vec<Block> {
    let side = crate::composer::side_view(app);
    let mut blocks = Vec::new();
    if let Some((id, title)) = side.parent {
        blocks.push(item(title, "Parent conversation", Act::Switch(id)));
        blocks.push(Block::Gap);
    }
    if side.loading && side.chats.is_empty() {
        blocks.push(Block::Soft("Loading side chats…".into()));
    }
    if !side.loading && side.error.is_none() && side.chats.is_empty() {
        blocks.push(Block::Soft("No side chats".into()));
    }
    for (id, title) in &side.chats {
        blocks.push(item(title.clone(), "Side chat", Act::Switch(id.clone())));
    }
    if side.more {
        blocks.push(item(
            "+ More side chats",
            "ctrl+n",
            Act::Side(Key::Ctrl('n')),
        ));
    }
    if let Some(error) = side.error {
        blocks.push(Block::Text(format!("Unable to load side chats: {error}")));
        blocks.push(buttons([("Retry  r", Act::Side(Key::Char('r')))]));
    }
    blocks.push(Block::Gap);
    let new = if side.creating {
        "Opening side chat…"
    } else {
        "New side chat  n"
    };
    blocks.push(buttons([
        (new, Act::Side(Key::Char('n'))),
        ("Choose model  m", Act::Run(Command::Btw)),
    ]));
    let chosen = cursor
        .writing
        .as_ref()
        .or(cursor.target.as_ref())
        .or(side.current.as_ref());
    let listed = |id: Option<&String>| side.chats.iter().find(|(chat, _)| Some(chat) == id);
    if let Some((id, title)) = listed(chosen).or_else(|| listed(side.current.as_ref())) {
        let reply = crate::composer::reply(app, id);
        let focused = cursor.writing.as_ref() == Some(id);
        blocks.push(Block::Gap);
        blocks.push(Block::Soft(format!("{title} · Side chat")));
        let thread = crate::composer::side_thread(app, id);
        if thread.earlier {
            blocks.push(Block::Soft("… earlier messages".into()));
        }
        if thread.messages.is_empty() && thread.error.is_none() {
            blocks.push(Block::Soft(
                if thread.loaded {
                    "No messages yet"
                } else {
                    "Loading messages…"
                }
                .into(),
            ));
        }
        for message in thread.messages {
            blocks.push(Block::Text(message));
        }
        if let Some(error) = thread.error {
            blocks.push(Block::Text(format!(
                "Unable to load messages: {}",
                safe(&error)
            )));
        }
        blocks.push(Block::Gap);
        blocks.push(Block::Head("Message".into()));
        blocks.push(Block::Field {
            text: reply.text,
            focused,
            act: Act::Focus(id.clone()),
        });
        if let Some(error) = reply.error {
            blocks.push(Block::Text(format!("Not sent: {}", safe(&error))));
        }
        let send = if reply.sending {
            "Sending…"
        } else {
            "↑ Send"
        };
        blocks.push(buttons([(send, Act::Send(id.clone()))]));
        blocks.push(Block::Soft(
            if focused {
                "Enter sends · Esc leaves the box"
            } else {
                "i writes a reply to this side chat"
            }
            .into(),
        ));
    }
    blocks
}
