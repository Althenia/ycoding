use super::{Act, Block, Cursor, buttons, item, safe};
use crate::{palette::Command, session::App, terminal::Key};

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
    if let Some((id, title)) = listed(chosen) {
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
