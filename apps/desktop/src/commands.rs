use crate::management::Tab;
use crate::palette::{Effect, SessionTool};
use crate::presentation::theme_command;
use crate::ui::{Intent, Page, SessionManage, SessionRow, State};

pub use crate::ui::{NEEDS_SESSION, NOT_RUNNING};

pub const SHARING_UNAVAILABLE: &str = "Session sharing is unavailable in the current backend and terminal client. No sharing change was sent.";
pub const NO_PARENT: &str = "This Session has no parent.";
pub const NO_SIBLINGS: &str = "No subagent Sessions are available.";
pub const SIBLINGS_INCOMPLETE: &str =
    "Some subagents are not loaded yet. Open Activity to select a Session.";

#[derive(Clone, Copy, Debug, Default)]
pub struct Scope<'a> {
    pub revision: Option<u64>,
    pub session: Option<&'a SessionRow>,
}

impl<'a> Scope<'a> {
    pub fn of(state: &'a State) -> Self {
        let revision = state.connection.revision();
        Self {
            revision,
            session: state
                .chat
                .session
                .as_ref()
                .filter(|_| revision.is_some() && matches!(state.page, Page::Chat | Page::Team)),
        }
    }
}

fn intent(intent: Intent) -> Effect {
    Effect::Intent(Box::new(intent))
}

pub fn run(name: &str, args: &str, scope: &Scope<'_>) -> Option<Effect> {
    if let Some(effect) = common(name, args) {
        return Some(effect);
    }
    match name {
        "goal" => {
            return scope
                .session
                .and(scope.revision)
                .map(|_| Effect::Goal(args.trim().into()));
        }
        "editor" => return Some(Effect::SessionTool(SessionTool::EditDraft)),
        "prompt" => return Some(Effect::SessionTool(SessionTool::Generation(args.into()))),
        _ => {}
    }
    let session_command = matches!(
        name,
        "parent"
            | "next-child"
            | "previous-child"
            | "find"
            | "canvas"
            | "focus-sheet"
            | "timeline"
            | "previous-view"
            | "next-view"
            | "terminals"
            | "session-actions"
            | "btw"
            | "btw-send"
            | "suggest"
            | "undo"
            | "processes"
            | "variants"
            | "background"
            | "interrupt"
            | "defer"
            | "sandbox"
            | "always-ask"
            | "approve-for-me"
            | "auto"
            | "archive"
            | "unarchive"
            | "delete"
            | "compact"
            | "redo"
            | "fork"
            | "rename"
            | "cd"
            | "daybreak"
            | "copy"
    );
    if !session_command {
        return None;
    }
    let Some(session) = scope.session else {
        return Some(Effect::Note(NEEDS_SESSION.into()));
    };
    Some(match name {
        "parent" => match (&session.parent_id, scope.revision) {
            (Some(parent), Some(revision)) => intent(Intent::SelectSession {
                revision,
                session_id: parent.clone(),
            }),
            (Some(_), None) => return None,
            (None, _) => Effect::Note(NO_PARENT.into()),
        },
        "next-child" | "previous-child" => intent(Intent::OpenSibling {
            revision: scope.revision?,
            session_id: session.id.clone(),
            parent_id: session.parent_id.clone(),
            forward: name == "next-child",
        }),
        "find" => Effect::Find(args.trim().to_owned()),
        "canvas" => Effect::AtelierView(crate::atelier::View::Canvas),
        "focus-sheet" => Effect::AtelierView(crate::atelier::View::Focus),
        "timeline" => Effect::AtelierView(crate::atelier::View::Timeline),
        "previous-view" | "next-view" => Effect::AtelierCycle(name == "next-view"),
        "copy" => Effect::CopyTranscript,
        "terminals" => Effect::SessionTool(SessionTool::Terminals),
        "session-actions" => Effect::SessionTool(SessionTool::Assist),
        "btw" => Effect::SessionTool(SessionTool::SideChat(args.into())),
        "btw-send" => Effect::SessionTool(SessionTool::MessageParent(args.into())),
        "suggest" => Effect::SessionTool(SessionTool::Prediction(args.into())),
        "undo" => Effect::SessionTool(SessionTool::Undo),
        "processes" => Effect::Processes,
        "variants" => Effect::Models,
        "background" | "interrupt" if !session.running => Effect::Note(NOT_RUNNING.into()),
        "interrupt" => intent(Intent::Stop {
            revision: scope.revision?,
            session_id: session.id.clone(),
        }),
        _ => Effect::ManageSession(SessionManage::command(name, args)?),
    })
}

pub fn composer(text: &str, locked: bool, state: &State) -> Option<Effect> {
    if locked {
        return None;
    }
    let crate::slash::SlashAction::Local { name, args } = crate::slash::composer_slash(text, &[])
    else {
        return None;
    };
    if name == "goal"
        && (state.page != Page::Chat
            || state.connection.revision().is_none()
            || state
                .chat
                .session
                .as_ref()
                .is_none_or(|row| state.chat.selected_session.as_ref() != Some(&row.id)))
    {
        return Some(Effect::Note(NEEDS_SESSION.into()));
    }
    if name == "btw-send"
        && !state
            .chat
            .tool_session
            .as_ref()
            .is_some_and(|session| session.btw && session.parent_id.is_some())
    {
        return Some(Effect::Note(
            "Only a BTW side chat can message its parent.".into(),
        ));
    }
    let effect = run(&name, &args, &Scope::of(state))
        .unwrap_or_else(|| Effect::Note(unavailable(&name, &args)));
    if matches!(effect, Effect::ManageSession(SessionManage::Redo))
        && let Err(Some(message)) = crate::view::manage_session(state, SessionManage::Redo)
    {
        return Some(Effect::Note(message.into()));
    }
    Some(effect)
}

fn unavailable(name: &str, args: &str) -> String {
    match name {
        "rename" => "Add a title after /rename.".into(),
        "cd" => "Add an absolute working directory after /cd.".into(),
        "move" => "Use /cd with an absolute working directory to move this Session.".into(),
        "daybreak" => "Use /daybreak blue, /daybreak red or /daybreak off.".into(),
        "always-ask" | "approve-for-me" | "auto" if !args.is_empty() => {
            format!("Use /{name} without arguments.")
        }
        "sandbox" => "Use /sandbox, /sandbox sandboxed, or /sandbox full_access.".into(),
        _ => format!("/{name} is not available in the native Desktop window. The draft was kept."),
    }
}

pub fn sibling<'a>(ids: &'a [String], current: &str, forward: bool) -> Option<&'a str> {
    let mut sorted: Vec<&String> = ids.iter().collect();
    sorted.sort();
    sorted.dedup();
    let count = sorted.len();
    if count == 0 {
        return None;
    }
    let index = match sorted.iter().position(|id| *id == current) {
        None if forward => 0,
        None => count - 1,
        Some(index) if forward => (index + 1) % count,
        Some(index) => (index + count - 1) % count,
    };
    Some(sorted[index].as_str())
}

fn common(name: &str, args: &str) -> Option<Effect> {
    Some(match name {
        "docs" => Effect::Documentation,
        "new" => intent(Intent::NewChat),
        "sessions" => intent(Intent::Show(Page::Sessions)),
        "dot-threads" => intent(Intent::Show(Page::DotThreads)),
        "projects" => intent(Intent::Show(Page::Projects)),
        "workspaces" => intent(Intent::Show(Page::Workspaces)),
        "usage" => intent(Intent::Show(Page::Usage)),
        "settings" => intent(Intent::Show(Page::Settings)),
        "models" => Effect::Models,
        "exit" => Effect::ConfirmQuit,
        "theme" | "themes" => match theme_command(args) {
            Ok(None) => Effect::Appearance,
            Ok(Some(theme)) => Effect::Theme(theme),
            Err(problem) => Effect::Note(problem.into()),
        },
        "sidebar" => Effect::ToggleSwitcher,
        "companion" => Effect::ToggleCompanion,
        "live-control" => Effect::ToggleLiveControl,
        "toggle-thinking" => Effect::ToggleThinking,
        "share" | "unshare" => Effect::Note(SHARING_UNAVAILABLE.into()),
        "stash" => Effect::Stash,
        _ => Effect::Panel(Tab::for_command(name)?),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exit_requests_confirmation_before_quitting() {
        assert_eq!(
            run("exit", "", &Scope::default()),
            Some(Effect::ConfirmQuit)
        );
        assert!(!Effect::ConfirmQuit.clears_composer());
        assert!(!Effect::Note("unavailable".into()).clears_composer());
        assert!(Effect::Documentation.clears_composer());
    }

    #[test]
    fn docs_command_opens_the_documentation() {
        assert!(matches!(
            run("docs", "", &Scope::default()),
            Some(Effect::Documentation)
        ));
    }

    #[test]
    fn variants_opens_the_model_picker_for_the_selected_session() {
        let session = row(None, false);
        assert!(matches!(
            run(
                "variants",
                "",
                &Scope {
                    revision: Some(1),
                    session: Some(&session)
                }
            ),
            Some(Effect::Models)
        ));
    }

    fn row(parent: Option<&str>, running: bool) -> SessionRow {
        SessionRow {
            id: "ses_child".into(),
            title: "Child".into(),
            directory: None,
            parent_id: parent.map(str::to_owned),
            origin: None,
            activity: 0,
            archived: false,
            removed: false,
            removed: false,
            pinned: false,
            ordinary: false,
            status_known: true,
            running,
            waiting: false,
        }
    }

    #[test]
    fn common_commands_resolve_without_a_session() {
        let scope = Scope::default();
        let note = |text: &str| Some(Effect::Note(text.into()));
        assert_eq!(run("sidebar", "", &scope), Some(Effect::ToggleSwitcher));
        assert_eq!(run("companion", "", &scope), Some(Effect::ToggleCompanion));
        assert_eq!(
            run("toggle-thinking", "", &scope),
            Some(Effect::ToggleThinking)
        );
        assert_eq!(run("stash", "", &scope), Some(Effect::Stash));
        assert_eq!(run("themes", "", &scope), Some(Effect::Appearance));
        assert_eq!(
            run("theme", "onedark-pro", &scope),
            Some(Effect::Theme("onedark-pro"))
        );
        assert_eq!(
            run("theme", "neon", &scope),
            note("Choose a listed theme from Appearance.")
        );
        assert_eq!(run("share", "", &scope), note(SHARING_UNAVAILABLE));
        assert_eq!(run("unshare", "", &scope), note(SHARING_UNAVAILABLE));
        for (name, tab) in [
            ("plugins", Tab::Plugins),
            ("remote", Tab::RemotePairing),
            ("browser", Tab::Browser),
            ("status", Tab::Status),
            ("dots", Tab::Dots),
        ] {
            assert_eq!(run(name, "", &scope), Some(Effect::Panel(tab)), "{name}");
        }
        for name in [
            "parent",
            "next-child",
            "previous-child",
            "find",
            "terminals",
            "session-actions",
            "processes",
            "background",
            "compact",
            "redo",
            "fork",
            "rename",
        ] {
            assert_eq!(run(name, "", &scope), note(NEEDS_SESSION), "{name}");
        }
    }

    #[test]
    fn composer_text_resolves_local_commands_in_scope() {
        let mut state = State::default();
        state.connection.phase = crate::ui::ConnectionPhase::Ready {
            revision: 2,
            version: "1".into(),
            pid: 1,
        };
        assert_eq!(
            composer("/sidebar", false, &state),
            Some(Effect::ToggleSwitcher)
        );
        assert_eq!(composer("/sidebar", true, &state), None);
        assert_eq!(
            composer("/theme dark", false, &state),
            Some(Effect::Theme("dark"))
        );
        assert_eq!(composer("/THEMES", false, &state), Some(Effect::Appearance));
        assert_eq!(
            composer("/find needle", false, &state),
            Some(Effect::Note(NEEDS_SESSION.into()))
        );
        state.chat.session = Some(row(None, false));
        assert_eq!(
            composer("/find needle here", false, &state),
            Some(Effect::Find("needle here".into()))
        );
        assert_eq!(composer("hello", false, &state), None);
        assert_eq!(composer("/unknown-backend", false, &state), None);
        state.page = Page::Settings;
        assert_eq!(
            composer("/find x", false, &state),
            Some(Effect::Note(NEEDS_SESSION.into()))
        );
    }

    #[test]
    fn composer_dispatches_session_built_ins_to_their_operations() {
        let mut state = State::default();
        state.connection.phase = crate::ui::ConnectionPhase::Ready {
            revision: 2,
            version: "1".into(),
            pid: 1,
        };
        state.chat.session = Some(row(None, false));
        let manage = |change| Some(Effect::ManageSession(change));
        let note = |text: &str| Some(Effect::Note(text.into()));
        assert_eq!(
            composer("/compact", false, &state),
            manage(SessionManage::Compact)
        );
        assert_eq!(
            composer("/summarize", false, &state),
            manage(SessionManage::Compact)
        );
        assert_eq!(
            composer("/rename New title", false, &state),
            manage(SessionManage::Rename("New title".into()))
        );
        assert_eq!(
            composer("/fork", false, &state),
            manage(SessionManage::Fork)
        );
        assert_eq!(
            composer("/cd /work/next", false, &state),
            manage(SessionManage::Move("/work/next".into()))
        );
        assert_eq!(
            composer("/daybreak red", false, &state),
            manage(SessionManage::Daybreak(Some(crate::ui::Daybreak::Red)))
        );
        assert_eq!(
            composer("/daybreak off", false, &state),
            manage(SessionManage::Daybreak(None))
        );
        assert_eq!(
            composer("/rename", false, &state),
            note("Add a title after /rename.")
        );
        assert_eq!(
            composer("/cd", false, &state),
            note("Add an absolute working directory after /cd.")
        );
        assert_eq!(
            composer("/daybreak soon", false, &state),
            note("Use /daybreak blue, /daybreak red or /daybreak off.")
        );
        assert_eq!(
            composer("/redo", false, &state),
            note("Refresh the Session before restoring a revert.")
        );
        state.chat.revert = crate::ui::Read::Ready(crate::ui::AtRevision {
            revision: 2,
            value: None,
        });
        assert_eq!(
            composer("/redo", false, &state),
            note("No revert is staged.")
        );
        assert_eq!(
            composer("/auto now", false, &state),
            note("Use /auto without arguments.")
        );
        assert_eq!(
            composer("/approve-for-me", false, &state),
            manage(SessionManage::SetApproval(
                crate::ui::Autonomy::ApproveForMe
            ))
        );
        assert_eq!(
            composer("/approve-for-me now", false, &state),
            note("Use /approve-for-me without arguments.")
        );
        assert_eq!(
            composer("/always-ask", false, &state),
            manage(SessionManage::SetApproval(crate::ui::Autonomy::Manual))
        );
        assert_eq!(
            composer("/auto", false, &state),
            manage(SessionManage::SetApproval(crate::ui::Autonomy::Auto))
        );
        assert_eq!(
            composer("/companion", false, &state),
            Some(Effect::ToggleCompanion)
        );
    }

    #[test]
    fn every_recognised_built_in_resolves_locally_instead_of_prompting() {
        let mut state = State::default();
        state.connection.phase = crate::ui::ConnectionPhase::Ready {
            revision: 2,
            version: "1".into(),
            pid: 1,
        };
        for session in [None, Some(row(Some("ses_parent"), true))] {
            state.chat.session = session;
            for command in crate::slash::BUILT_IN_SLASH_COMMANDS {
                for name in std::iter::once(command.name).chain(command.aliases.iter().copied()) {
                    for text in [format!("/{name}"), format!("/{name} argument")] {
                        assert!(
                            composer(&text, false, &state).is_some(),
                            "{text} would be sent as a prompt"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn siblings_wrap_in_sorted_order() {
        let ids: Vec<String> = ["ses_c", "ses_a", "ses_b", "ses_a"]
            .map(str::to_owned)
            .into();
        assert_eq!(sibling(&ids, "ses_a", true), Some("ses_b"));
        assert_eq!(sibling(&ids, "ses_a", false), Some("ses_c"));
        assert_eq!(sibling(&ids, "ses_c", true), Some("ses_a"));
        assert_eq!(sibling(&ids, "ses_root", true), Some("ses_a"));
        assert_eq!(sibling(&ids, "ses_root", false), Some("ses_c"));
        assert_eq!(sibling(&[], "ses_root", true), None);
    }

    #[test]
    fn session_commands_report_bun_outcomes() {
        let root = row(None, false);
        let scope = Scope {
            revision: Some(3),
            session: Some(&root),
        };
        assert_eq!(
            run("parent", "", &scope),
            Some(Effect::Note(NO_PARENT.into()))
        );
        assert_eq!(
            run("background", "", &scope),
            Some(Effect::Note(NOT_RUNNING.into()))
        );
        assert_eq!(
            run("find", " needle ", &scope),
            Some(Effect::Find("needle".into()))
        );
        assert_eq!(
            run("terminals", "", &scope),
            Some(Effect::SessionTool(SessionTool::Terminals))
        );
        assert_eq!(
            run("session-actions", "", &scope),
            Some(Effect::SessionTool(SessionTool::Assist))
        );
        assert_eq!(run("processes", "", &scope), Some(Effect::Processes));
        assert_eq!(
            run("next-child", "", &scope),
            Some(intent(Intent::OpenSibling {
                revision: 3,
                session_id: "ses_child".into(),
                parent_id: None,
                forward: true
            }))
        );
        let child = row(Some("ses_parent"), true);
        let scope = Scope {
            revision: Some(3),
            session: Some(&child),
        };
        assert_eq!(
            run("parent", "", &scope),
            Some(intent(Intent::SelectSession {
                revision: 3,
                session_id: "ses_parent".into()
            }))
        );
        assert_eq!(
            run("previous-child", "", &scope),
            Some(intent(Intent::OpenSibling {
                revision: 3,
                session_id: "ses_child".into(),
                parent_id: Some("ses_parent".into()),
                forward: false
            }))
        );
        assert_eq!(
            run("background", "", &scope),
            Some(Effect::ManageSession(SessionManage::Background))
        );
        assert_eq!(
            run("archive", "", &scope),
            Some(Effect::ManageSession(SessionManage::Archive))
        );
    }
}
