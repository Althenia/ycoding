use super::{Action, App, Modal};
use crate::{
    palette::Command,
    terminal::Key,
    tool_page::{Act, Kind, Page},
};

impl App {
    pub(super) fn run_typed(&mut self, command: Command) -> Action {
        match command {
            Command::Settings => {
                let next = crate::services::open(self, command);
                self.service(next)
            }
            Command::Export => {
                let next = crate::history::run(self, command);
                self.history(next)
            }
            _ => self.run(command),
        }
    }

    pub(super) fn more_key(&mut self, key: &Key, size: (usize, usize)) -> Option<Action> {
        if self.more_tools.is_none() && self.id.is_none() {
            return None;
        }
        let leader = self
            .leader
            .is_some_and(|at| at.elapsed() <= self.settings.leader_timeout());
        let toggle = (leader || !matches!(key, Key::Char(_)))
            && self.keymap.commands(leader, key).as_slice() == ["more_tools"];
        if let Some(mut page) = self.more_tools.take() {
            if self.keymap.leader(key) && self.keymap.uses_leader("more_tools") {
                self.leader = Some(std::time::Instant::now());
                self.more_tools = Some(page);
                return Some(Action::None);
            }
            self.leader = None;
            if toggle || matches!(key, Key::Ctrl('c') | Key::CtrlCPress) {
                return Some(Action::None);
            }
            match page.key(self, key, size) {
                Some(Act::Run(command)) => {
                    if crate::tool_page::current_tool(self) == Some(command) {
                        return Some(Action::None);
                    }
                    if !crate::palette::route_enabled(self, command) {
                        self.status("This tool is disabled", true);
                        return Some(Action::None);
                    }
                    crate::history::close_diff(self);
                    self.modal = Modal::None;
                    return Some(self.run(command));
                }
                Some(Act::Close) => {}
                _ => self.more_tools = Some(page),
            }
            return Some(Action::None);
        }
        if !toggle
            || self
                .reconnect_overlay_age(std::time::Instant::now())
                .is_some()
        {
            return None;
        }
        let eligible = match self.modal {
            Modal::None => {
                self.history.diff.is_some()
                    || (!self.pointer_overlays()
                        && !crate::find::engaged(self)
                        && crate::composer::visible(self).is_none())
            }
            _ => crate::tool_page::current_tool(self).is_some(),
        };
        if !eligible {
            return None;
        }
        self.leader = None;
        Some(self.open_tool_page(Kind::More))
    }

    pub(super) fn open_tool_page(&mut self, kind: Kind) -> Action {
        if kind == Kind::More {
            self.more_tools = Some(Box::new(Page::open(kind)));
            return Action::None;
        }
        self.more_tools = None;
        if matches!(
            kind,
            Kind::Attach | Kind::Location | Kind::Manage | Kind::Destination(_)
        ) {
            return self.open_destination(kind.destination());
        }
        let mut page = Page::open(kind);
        if kind == Kind::ToolDetails {
            page.pin_latest_tool(self);
        }
        self.modal = Modal::Tool(Box::new(page));
        Action::None
    }

    pub(super) fn tool_key(&mut self, key: Key, size: (usize, usize)) -> Action {
        if matches!(&self.modal, Modal::Tool(page) if page.detail.is_some()) {
            return self.detail_key(key, size);
        }
        if matches!(key, Key::Ctrl('c') | Key::CtrlCPress) {
            return Action::Quit;
        }
        let mut page = match std::mem::take(&mut self.modal) {
            Modal::Tool(page) => page,
            other => {
                self.modal = other;
                return Action::None;
            }
        };
        let act = page.key(self, &key, size);
        if page.kind == Kind::SideChats
            && let Some(chat) = page.cursor.writing.as_ref().or(page.cursor.target.as_ref())
        {
            crate::composer::side_watch(self, chat);
        }
        match act {
            Some(Act::Close) => {
                if page.kind == Kind::SideChats {
                    self.composer.tab = None;
                }
                Action::None
            }
            Some(Act::Switch(id)) => {
                self.composer.tab = None;
                Action::Switch(id)
            }
            Some(Act::Focus(chat)) => {
                page.cursor.writing = Some(chat);
                self.modal = Modal::Tool(page);
                Action::None
            }
            Some(Act::Type(chat, key)) => {
                crate::composer::reply_edit(self, &chat, &key);
                self.modal = Modal::Tool(page);
                Action::None
            }
            Some(Act::Send(chat)) => {
                let next = crate::composer::reply_send(self, &chat);
                self.modal = Modal::Tool(page);
                self.compose(next)
            }
            Some(Act::Side(key)) => {
                let next = crate::composer::side_key(self, &key);
                self.modal = Modal::Tool(page);
                next.map_or(Action::None, |next| self.compose(next))
            }
            Some(Act::Run(command)) => {
                if matches!(command, Command::Tool(_)) || !self.tool_needs_session(command) {
                    self.run(command)
                } else {
                    self.modal = Modal::Tool(page);
                    self.status("Open a session first", true);
                    Action::None
                }
            }
            Some(Act::VoiceSettings) => {
                let next = crate::controls::open_page(self, crate::pages::PageId::Voice);
                self.service(next)
            }
            Some(Act::EditGoal) => {
                let next = crate::actions::run(self, Command::GoalSet);
                self.act(next)
            }
            Some(Act::Copy(text)) => {
                self.modal = Modal::Tool(page);
                Action::Copy(text)
            }
            Some(Act::Tab(target)) => {
                page.cursor = crate::tool_page::Cursor::default();
                page.cursor.target = Some(target);
                self.modal = Modal::Tool(page);
                Action::None
            }
            Some(Act::Shell(owner, id)) => {
                self.modal = Modal::Tool(page);
                if self.id.as_ref() != Some(&owner)
                    || !self.online
                    || !self.fresh
                    || !crate::composer::output(self, &id).is_some_and(|shell| shell.owner == owner)
                {
                    self.status("Shell no longer available for this call", true);
                    return Action::None;
                }
                self.remember_page();
                self.compose(crate::composer::Next::Output(id))
            }
            Some(Act::Source(path)) => {
                self.modal = Modal::Tool(page);
                if !self.online || !self.fresh || self.id.is_none() {
                    self.status("Reconnect to open the source file", true);
                    return Action::None;
                }
                self.remember_page();
                crate::files::open_path(self, &path).map_or(Action::None, Action::Files)
            }
            Some(Act::Turn(turn)) => {
                page.cursor.turn = turn;
                page.cursor.expanded = None;
                self.modal = Modal::Tool(page);
                Action::None
            }
            Some(Act::Expand(index)) => {
                page.cursor.expanded = (page.cursor.expanded != Some(index)).then_some(index);
                self.modal = Modal::Tool(page);
                Action::None
            }
            None => {
                self.modal = Modal::Tool(page);
                Action::None
            }
        }
    }

    fn tool_needs_session(&self, command: Command) -> bool {
        self.id.is_none()
            && matches!(
                command,
                Command::Context
                    | Command::Changes
                    | Command::Rename
                    | Command::Fork
                    | Command::Move
                    | Command::Undo
                    | Command::SessionMemory
                    | Command::Btw
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app() -> App {
        App::new(
            ycoding_client::Location {
                directory: "/synthetic".into(),
                workspace_id: None,
            },
            crate::launch::Selection::Exact("ses_test".into()),
        )
    }

    fn shown(app: &App) -> String {
        crate::view::frame(app, (140, 42))
            .lines
            .iter()
            .map(|line| line.text.as_str())
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn more_marks_each_open_destination_and_escape_returns_to_it() {
        let size = (140, 42);
        for view in [
            crate::sheet::View::Board,
            crate::sheet::View::Focus,
            crate::sheet::View::Timeline,
        ] {
            for (index, name) in [
                "Sessions",
                "Projects",
                "Activity",
                "Running",
                "Review",
                "Changes",
                "Context",
                "Usage",
                "Settings",
                "Artifacts",
            ]
            .into_iter()
            .enumerate()
            {
                let mut app = app();
                app.online = true;
                app.fresh = true;
                app.presentation_time = Some(123_000);
                app.sheets.view = view;
                app.transcript.info = serde_json::json!({"id":"ses_test","title":"Working"});
                app.draft.insert("keep this draft");
                app.edit(Key::Function(10, false), size);
                assert!(shown(&app).contains("Artifacts"));
                for _ in 0..index {
                    app.edit(Key::Down, size);
                }
                app.edit(Key::Enter, size);
                let entered = shown(&app);
                app.edit(Key::Function(10, false), size);
                let reopened = shown(&app);
                assert!(
                    reopened.contains(&format!("{name} ✓")),
                    "{view:?}: {name}\n{reopened}"
                );
                app.edit(Key::Escape, size);
                assert_eq!(shown(&app), entered, "{view:?}: {name}");
                assert_eq!(app.draft.text(), "keep this draft");
            }
        }
    }

    #[test]
    fn clicking_more_above_a_page_switches_to_another_destination_without_editing_the_draft() {
        let mut app = app();
        let size = (140, 42);
        app.online = true;
        app.fresh = true;
        app.draft.insert("keep this draft");
        app.run(Command::Sessions);
        app.edit(Key::Function(10, false), size);
        let menu = shown(&app);
        assert!(menu.contains("Sessions ✓"), "{menu}");
        let (row, line) = menu
            .lines()
            .enumerate()
            .find(|(_, line)| line.contains("Artifacts"))
            .unwrap();
        let col = crate::terminal::cell_width(&line[..line.find("Artifacts").unwrap()]);
        app.edit(Key::MouseDown { row, col }, size);
        app.edit(Key::Click { row, col }, size);
        assert!(shown(&app).contains("Conversation artifacts"));
        assert_eq!(app.draft.text(), "keep this draft");
    }

    #[test]
    fn voice_popup_shows_the_selected_voice_and_persona_and_opens_audio_settings() {
        let mut app = app();
        app.online = true;
        app.capabilities = crate::meeting::Capabilities::from_value(serde_json::json!({
            "voice_enabled":true, "voice_configured":true, "voice_provider":"openai"
        }));
        app.voice.sync_capabilities(&app.capabilities);
        app.voice.set_preferences(crate::voice::VoicePreferences {
            persona: crate::voice::VoicePreferences::default().persona.cycle(),
            voice: Some("meridian".into()),
            ..crate::voice::VoicePreferences::default()
        });
        app.open_tool_page(Kind::VoiceMenu);
        let menu = shown(&app);
        for word in [
            "Voice meridian",
            "Persona Guide",
            "Start voice conversation",
            "Voice & audio",
        ] {
            assert!(menu.contains(word), "{word}: {menu}");
        }
        assert!(!menu.contains("Start a meeting"));
        let (row, line) = menu
            .lines()
            .enumerate()
            .find(|(_, line)| line.contains("Voice & audio"))
            .unwrap();
        let col = crate::terminal::cell_width(&line[..line.find("Voice & audio").unwrap()]);
        app.edit(Key::Click { row, col }, (140, 42));
        let audio = shown(&app);
        assert!(
            audio.contains("Voice route and preview") && audio.contains("Current voice"),
            "{audio}"
        );
        assert!(!app.voice.is_active());
    }

    #[test]
    fn waveform_opens_current_voice_without_changing_meeting_defaults_or_the_session() {
        let size = (140, 42);
        for (loaded, ready) in [(false, false), (true, false), (true, true)] {
            let mut app = app();
            app.online = true;
            app.fresh = true;
            app.draft.insert("keep this draft");
            app.capabilities.loaded = loaded;
            app.capabilities.meeting_enabled = ready;
            app.capabilities.meeting_configured = ready;
            app.open_tool_page(Kind::MeetingMenu);
            let menu = shown(&app);
            assert_eq!(menu.matches("Voice & audio").count(), 1, "{menu}");
            assert_eq!(menu.contains("Start a meeting"), ready, "{menu}");
            assert!(menu.contains("Live Control"), "{menu}");
            let (row, line) = menu
                .lines()
                .enumerate()
                .find(|(_, line)| line.contains("Voice & audio"))
                .unwrap();
            let col = crate::terminal::cell_width(&line[..line.find("Voice & audio").unwrap()]);
            app.edit(Key::MouseDown { row, col }, size);
            app.edit(Key::Click { row, col }, size);
            let audio = shown(&app);
            assert!(
                audio.contains("Current voice") && audio.contains("Voice route and preview"),
                "{audio}"
            );
            assert!(!audio.contains("Recording defaults"));
            assert!(!app.voice.is_active());
            app.edit(Key::Escape, size);
            app.run(Command::MeetingDefaults);
            let defaults = shown(&app);
            assert!(
                defaults.contains("Recording defaults") && defaults.contains("Audio source"),
                "{defaults}"
            );
            assert!(!defaults.contains("Current voice"));
            assert_eq!(app.id.as_deref(), Some("ses_test"));
            assert_eq!(app.draft.text(), "keep this draft");
        }
    }

    #[test]
    fn existing_commands_open_the_pages_and_escape_keeps_the_draft() {
        for (command, heading) in [
            (Command::Sessions, "Session library"),
            (Command::Pending, "Pending messages"),
            (Command::Reviews, "Notifications inbox"),
            (Command::GoalSet, "Session goal"),
        ] {
            let mut app = app();
            app.id = Some("ses_test".into());
            app.draft.insert("keep this draft");
            app.run(command);
            let page = shown(&app);
            assert!(page.contains(heading), "{heading} missing in {page}");
            app.edit(Key::Escape, (140, 42));
            assert!(matches!(app.modal, Modal::None), "{heading}");
            assert_eq!(app.draft.text(), "keep this draft", "{heading}");
        }
    }

    #[test]
    fn every_page_at_80_by_24_reaches_every_line_and_says_how_to_leave() {
        use crate::terminal::Key;
        let size = (80, 24);
        let mut app = app();
        app.id = Some("ses_test".into());
        app.transcript.info = serde_json::json!({"id":"ses_test"});
        app.autonomy = serde_json::json!({"goal": {"status": "active",
            "text": "keep every line of a long goal reachable ".repeat(40) + "LAST WORDS"}});
        app.recall.older_left_out = true;
        for kind in [
            Kind::Attach,
            Kind::More,
            Kind::Location,
            Kind::Manage,
            Kind::Goal,
            Kind::Profile,
            Kind::ToolDetails,
            Kind::Recall,
            Kind::SideChats,
            Kind::VoiceMenu,
            Kind::MeetingMenu,
        ] {
            app.open_tool_page(kind);
            let mut seen = String::new();
            for _ in 0..20 {
                let shown = crate::view::frame(&app, size)
                    .lines
                    .iter()
                    .map(|line| line.text.clone())
                    .collect::<Vec<_>>()
                    .join("\n");
                assert!(shown.contains("esc close"), "{kind:?}\n{shown}");
                seen.push_str(&shown);
                if !shown.contains("↓ more") {
                    break;
                }
                app.edit(Key::PageDown, size);
            }
            assert!(!seen.is_empty());
            if kind == Kind::Recall {
                for text in ["Older recalls are not listed here.", "Session library"] {
                    assert!(seen.contains(text), "{text}\n{seen}");
                }
            }
            if kind == Kind::Goal {
                for text in ["LAST WORDS", "Update goal", "after it verifies"] {
                    assert!(seen.contains(text), "{text}\n{seen}");
                }
            }
        }
    }

    fn recall_page() -> App {
        let mut app = app();
        app.id = Some("ses_test".into());
        app.transcript.info = serde_json::json!({"id":"ses_test"});
        app.transcript.messages = vec![
            serde_json::json!({"id":"msg_1","type":"user","text":"hello","time":{"created":1}}),
        ];
        app.open_tool_page(Kind::Recall);
        app
    }

    fn receipt() -> serde_json::Value {
        serde_json::json!({"id":"evt_1","type":"session.recall.recorded","created":2,"data":{
            "key":"k1","trigger":"prompt","methods":["bm25"],"outcome":"injected",
            "items":[{"kind":"memory","id":"facts/one","stage":"injected","method":"bm25",
                "source":{"id":"seed","revision":"1"}}],
            "elapsedMs":3,"injectedTokens":12}})
    }

    #[test]
    fn the_recall_page_says_loading_until_the_read_has_finished() {
        let mut app = recall_page();
        let page = shown(&app);
        assert!(page.contains("Recalls are still loading"), "{page}");
        assert!(!page.contains("0 recalls"), "{page}");

        app.recall.event(&receipt());
        let page = shown(&app);
        assert!(page.contains("Still loading recalls · 1 so far"), "{page}");
        assert!(page.contains("facts/one"), "{page}");

        let mut empty = recall_page();
        empty.recall_read(Ok(crate::recall::Recall::with_gaps(false, false)));
        let page = shown(&empty);
        assert!(page.contains("0 recalls in the loaded history"), "{page}");
        assert!(!page.contains("still loading"), "{page}");
    }

    #[test]
    fn a_failed_recall_read_says_so_and_keeps_what_was_read() {
        let mut app = recall_page();
        app.recall.event(&receipt());
        app.recall_read(Err(std::io::Error::other("page refused")));
        let page = shown(&app);
        assert!(page.contains("1 recall in the loaded history"), "{page}");
        assert!(page.contains("Some recalls could not be read."), "{page}");
        assert!(page.contains("facts/one"), "{page}");
        assert!(!page.contains("still loading"), "{page}");

        let mut none = recall_page();
        none.recall_read(Err(std::io::Error::other("page refused")));
        let page = shown(&none);
        assert!(page.contains("Recalls could not be read"), "{page}");
        assert!(!page.contains("0 recalls"), "{page}");

        let mut chat = recall_page();
        chat.modal = crate::session::Modal::None;
        chat.recall_read(Err(std::io::Error::other("page refused")));
        let page = shown(&chat);
        assert!(!page.contains("page refused"), "{page}");
        chat.open_tool_page(Kind::Recall);
        let page = shown(&chat);
        assert!(page.contains("Recalls could not be read"), "{page}");

        let mut partial = recall_page();
        partial.recall_read(Ok(crate::recall::Recall::with_gaps(false, true)));
        let page = shown(&partial);
        assert!(page.contains("Recalls could not be read"), "{page}");
        assert!(!page.contains("0 recalls"), "{page}");
    }

    fn page_keys(app: &App) -> Vec<String> {
        let Modal::Tool(page) = &app.modal else {
            panic!("expected the recall page");
        };
        crate::recall::listing(app, &page.cursor.turn)
            .entries
            .iter()
            .map(|(entry, _)| entry["data"]["key"].as_str().unwrap().to_owned())
            .collect()
    }

    fn press(app: &mut App, button: usize) {
        app.edit(Key::Home, (140, 42));
        for _ in 0..button {
            app.edit(Key::Right, (140, 42));
        }
        app.edit(Key::Enter, (140, 42));
    }

    #[test]
    fn the_recall_page_of_a_long_session_reaches_every_entry_from_either_end() {
        const OLDEST: usize = 0;
        const OLDER: usize = 1;
        const NEWER: usize = 2;
        const NEWEST: usize = 3;
        let long = |count: usize| {
            (0..count).map(|index| {
                let mut row = receipt();
                row["id"] = serde_json::json!(format!("evt_{index:04}"));
                row["created"] = serde_json::json!(index + 2);
                row["data"]["key"] = serde_json::json!(format!("k{index}"));
                row["data"]["items"][0]["id"] = serde_json::json!(format!("facts/{index}"));
                row
            })
        };
        let keys = |range: std::ops::Range<usize>| {
            range.map(|index| format!("k{index}")).collect::<Vec<_>>()
        };
        let mut app = recall_page();
        for row in long(650) {
            app.recall.event(&row);
        }
        app.recall.finished = true;
        assert_eq!(page_keys(&app), keys(450..650));
        let page = shown(&app);
        assert!(page.contains("200 recalls on this page · newest"), "{page}");
        assert!(
            !page.contains("Older recalls are not listed here."),
            "{page}"
        );

        press(&mut app, OLDEST);
        assert_eq!(page_keys(&app), keys(0..200));
        let page = shown(&app);
        assert!(
            page.contains("oldest") && page.contains("facts/0"),
            "{page}"
        );
        let mut walked = page_keys(&app);
        for _ in 0..3 {
            press(&mut app, NEWER);
            walked.extend(page_keys(&app));
        }
        assert_eq!(walked, keys(0..650));

        press(&mut app, NEWEST);
        let mut walked = page_keys(&app);
        for _ in 0..3 {
            press(&mut app, OLDER);
            walked.splice(0..0, page_keys(&app));
        }
        assert_eq!(walked, keys(0..650));
        assert_eq!(page_keys(&app), keys(0..50));

        press(&mut app, NEWEST);
        press(&mut app, OLDER);
        assert_eq!(page_keys(&app), keys(250..450));
        app.recall = crate::recall::Recall::with_gaps(false, false);
        for row in long(650) {
            app.recall.event(&row);
        }
        assert_eq!(page_keys(&app), keys(250..450));
        app.recall.event(&long(651).next_back().unwrap());
        assert_eq!(page_keys(&app), keys(250..450));

        app.recall.older_left_out = true;
        let page = shown(&app);
        assert!(
            page.contains("Older recalls are not listed here."),
            "{page}"
        );
    }

    #[test]
    fn every_tool_page_draws_its_body_in_the_app_frame() {
        let size = (140, 42);
        let mut app = app();
        app.id = Some("ses_test".into());
        app.transcript.info = serde_json::json!({"id":"ses_test"});
        app.open_tool_page(Kind::Goal);
        let waiting = shown(&app);
        assert!(waiting.contains("Waiting for goal status."), "{waiting}");
        assert!(!waiting.contains("No goal set."), "{waiting}");
        app.apply_autonomy(serde_json::json!({
            "revision": 1, "permissions": "manual", "guardrails": "manual", "answers": "manual",
            "effective": {"permissions": "manual", "guardrails": "manual", "answers": "manual", "execution": "sandboxed"}
        }));
        let empty = shown(&app);
        assert!(empty.contains("No goal set."), "{empty}");
        assert!(!empty.contains("Waiting for goal status."), "{empty}");
        for (kind, body) in [
            (Kind::Goal, "No goal set."),
            (Kind::Profile, "Search models"),
            (Kind::SideChats, "No side chats"),
        ] {
            app.open_tool_page(kind);
            let shown = crate::view::frame(&app, size)
                .lines
                .iter()
                .map(|line| line.text.clone())
                .collect::<Vec<_>>()
                .join("\n");
            assert!(shown.contains(body), "{kind:?}\n{shown}");
        }
    }

    #[test]
    fn a_reply_from_the_side_chats_page_sends_once_keeps_failed_text_and_spares_the_draft() {
        use crate::composer::{self, Op, Outcome, Tab};
        let size = (140, 42);
        let mut app = app();
        app.id = Some("ses_test".into());
        app.online = true;
        app.fresh = true;
        app.draft.insert("keep this draft");
        app.composer.tab = Some(Tab::SideChats);
        let Some(Op::SideChats { generation, .. }) = composer::due(&mut app) else {
            panic!("expected a side chat read");
        };
        composer::apply(
            &mut app,
            Outcome::SideChats(
                generation,
                true,
                Ok((
                    vec![
                        serde_json::json!({"id":"ses_side","parentID":"ses_test","agent":"btw",
                        "title":"Voice quality","time":{"created":1}}),
                    ],
                    None,
                )),
            ),
        );
        app.transcript.info = serde_json::json!({"id":"ses_test"});
        app.open_tool_page(Kind::SideChats);
        app.edit(Key::Char('i'), size);
        app.edit(Key::Char('n'), size);
        app.edit(Key::Paste("ow".into()), size);
        let Action::Composer(first) = app.edit(Key::Enter, size) else {
            panic!("expected a reply");
        };
        let Op::Reply { chat, id, text } = first.clone() else {
            panic!("expected a reply");
        };
        assert_eq!((chat.as_str(), text.as_str()), ("ses_side", "now"));
        assert!(matches!(app.edit(Key::Enter, size), Action::None));
        composer::apply(
            &mut app,
            Outcome::Mutated(first, Err("the session is archived".into())),
        );
        let shown = crate::view::frame(&app, size)
            .lines
            .iter()
            .map(|line| line.text.clone())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            shown.contains("Not sent: the session is archived"),
            "{shown}"
        );
        assert!(shown.contains("now▏"), "{shown}");
        let Action::Composer(second) = app.edit(Key::Enter, size) else {
            panic!("expected a retry");
        };
        assert!(matches!(&second, Op::Reply { id: again, .. } if *again == id));
        composer::apply(&mut app, Outcome::Mutated(second, Ok(())));
        assert_eq!(composer::reply(&app, "ses_side").text, "");
        assert_eq!(app.draft.text(), "keep this draft");
    }
}

#[cfg(test)]
mod detail_acceptance {
    use super::{Action, App, Command, Key, Kind};
    use crate::{
        launch::Selection,
        services::{DotsOp, Request},
        settings::Settings,
        terminal::cell_width,
        testing::{self, Grid},
        view,
    };
    use serde_json::json;
    use ycoding_client::Location;

    const WIDE: (usize, usize) = (168, 48);
    const COMPACT: (usize, usize) = (80, 24);
    const DRAFT: &str = "เก็บไว้ 🪷\nDon't send: /review ?";
    const DETAILS: &[(&str, &str, &str)] = &[
        ("sessions", "Session library", "Workspace"),
        ("projects", "Projects", "Workspace"),
        ("project", "Project overview", "Workspace"),
        ("members", "Project members", "Workspace"),
        ("newproject", "Create project", "Workspace"),
        ("projectsettings", "Project settings", "Workspace"),
        ("spaces", "Workspaces", "Workspace"),
        ("location", "Chat location", "Workspace"),
        ("directory", "Change directory", "Workspace"),
        ("manage", "Manage session", "Conversation"),
        ("archive", "Archived sessions", "Conversation"),
        ("rename", "Rename session", "Conversation"),
        ("fork", "Fork session", "Conversation"),
        ("newfork", "New fork", "Conversation"),
        ("share", "Share session", "Conversation"),
        ("move", "Move session", "Conversation"),
        ("export", "Export transcript", "Conversation"),
        ("find", "Find in conversation", "Conversation"),
        ("message", "Message actions", "Conversation"),
        ("editor", "Draft editor", "Conversation"),
        ("attach", "Attach context", "Conversation"),
        ("mention", "Mention", "Conversation"),
        ("more", "More tools", "Conversation"),
        ("prompt", "Generate prompt", "Conversation"),
        ("suggest", "Suggested reply", "Conversation"),
        ("stash", "Stashed drafts", "Conversation"),
        ("side", "Side chats", "Conversation"),
        ("btw", "Side chat", "Conversation"),
        ("pending", "Pending prompts", "Conversation"),
        ("retry", "Recover draft", "Conversation"),
        ("goal", "Autonomous goal", "Conversation"),
        ("setgoal", "Set autonomous goal", "Conversation"),
        ("terminal", "Session terminal", "Conversation"),
        ("team", "Team & shells", "Team & work"),
        ("tasks", "Running tasks", "Team & work"),
        ("swarm", "Swarm", "Team & work"),
        ("office", "Office", "Team & work"),
        ("subagents", "Subagents", "Team & work"),
        ("agent", "Agent details", "Team & work"),
        ("shells", "Shells", "Team & work"),
        ("shellarchive", "Archived shells", "Team & work"),
        ("shell", "Shell output", "Team & work"),
        ("tool", "Tool details", "Team & work"),
        ("changes", "Captured changes", "Team & work"),
        ("diff", "Compare revisions", "Team & work"),
        ("files", "Files & artifacts", "Team & work"),
        ("artifacts", "Artifacts", "Team & work"),
        ("artifact", "Artifact viewer", "Team & work"),
        ("image", "Image viewer", "Team & work"),
        ("answer", "Interactive answer", "Team & work"),
        ("undo", "Undo changes?", "Team & work"),
        ("reviews", "Pending decisions", "Review & decisions"),
        ("decisions", "Decision history", "Review & decisions"),
        ("autonomy", "Autonomy", "Review & decisions"),
        ("approve", "Allow this edit?", "Review & decisions"),
        ("guard", "Guardrail review", "Review & decisions"),
        ("question", "Choose a target", "Review & decisions"),
        ("form", "Answer form", "Review & decisions"),
        ("settled", "Decision receipt", "Review & decisions"),
        (
            "delete",
            "Delete session permanently?",
            "Review & decisions",
        ),
        ("unlink", "Remove from workspace?", "Review & decisions"),
        ("remove", "Remove project?", "Review & decisions"),
        ("discard", "Discard this draft?", "Review & decisions"),
        ("stop", "Stop this task?", "Review & decisions"),
        ("restore", "Restore three files?", "Review & decisions"),
        ("exit", "Leave YCoding?", "Review & decisions"),
        ("meet", "Meetings", "Meetings & voice"),
        ("live", "Live meeting", "Meetings & voice"),
        ("meetmenu", "Meeting controls", "Meetings & voice"),
        ("source", "Audio source", "Meetings & voice"),
        ("link", "Join meeting", "Meetings & voice"),
        ("transcript", "Live transcript", "Meetings & voice"),
        ("notes", "Meeting notes", "Meetings & voice"),
        ("activity", "Meeting activity", "Meetings & voice"),
        ("speech", "Speech", "Meetings & voice"),
        ("ask", "Ask about meeting", "Meetings & voice"),
        ("end", "End meeting?", "Meetings & voice"),
        ("recaps", "Meeting history", "Meetings & voice"),
        ("recap", "Meeting recap", "Meetings & voice"),
        (
            "meetingactions",
            "Review meeting actions",
            "Meetings & voice",
        ),
        ("voice", "Voice conversation", "Meetings & voice"),
        ("voicemenu", "Voice controls", "Meetings & voice"),
        ("control", "Live control", "Meetings & voice"),
        ("browser", "Isolated browser", "Meetings & voice"),
        ("chrome", "Connect Chrome", "Meetings & voice"),
        ("usage", "Usage", "Insights"),
        ("cost", "Model costs", "Insights"),
        ("quota", "Provider quotas", "Insights"),
        ("incidents", "Incidents", "Insights"),
        ("incident", "Incident details", "Insights"),
        ("context", "Context window", "Insights"),
        ("recall", "Cue & Recall", "Insights"),
        ("memory", "Session memory", "Insights"),
        ("summary", "Conversation summary", "Insights"),
        ("monitor", "Runtime monitor", "Insights"),
        ("models", "Model picker", "Tools & connections"),
        ("variants", "Model variant", "Tools & connections"),
        ("profile", "Model profile", "Tools & connections"),
        ("providers", "Provider registry", "Tools & connections"),
        ("agents", "Agent picker", "Tools & connections"),
        ("skills", "Skills", "Tools & connections"),
        ("skill", "Skill details", "Tools & connections"),
        ("sessionSkills", "Session skills", "Tools & connections"),
        ("mcp", "MCP servers", "Tools & connections"),
        ("connect", "Connect integration", "Tools & connections"),
        ("plugins", "Plugins", "Tools & connections"),
        ("dots", "Dots connection", "Tools & connections"),
        ("threads", "Dot threads", "Tools & connections"),
        ("thread", "Dot thread", "Tools & connections"),
        ("system", "System overview", "Tools & connections"),
        ("machines", "Machine manager", "Tools & connections"),
        ("remote", "Remote connection", "Tools & connections"),
        ("start", "Start YCoding", "Tools & connections"),
        ("pair", "Pair a device", "Tools & connections"),
        ("account", "Account & devices", "Tools & connections"),
        ("signin", "Sign in", "Tools & connections"),
        ("invite", "Workspace invitation", "Tools & connections"),
        ("code", "Manual sign-in", "Tools & connections"),
        ("status", "Connection status", "Tools & connections"),
        ("debug", "Diagnostics", "Tools & connections"),
        ("scrap", "Debug log", "Tools & connections"),
        ("update", "Update YCoding", "Tools & connections"),
        ("repair", "Runtime recovery", "Tools & connections"),
        ("settings", "Settings", "Preferences"),
        ("setappearance", "Appearance", "Preferences"),
        ("setworkspace", "Workspace", "Preferences"),
        ("setnotifications", "Notifications", "Preferences"),
        ("setshortcuts", "Keyboard shortcuts", "Preferences"),
        ("setoffice", "Office layout", "Preferences"),
        ("setmodels", "Models & providers", "Preferences"),
        ("setagents", "Agents & skills", "Preferences"),
        ("setvoice", "Voice & audio", "Preferences"),
        ("setmeet", "Meeting defaults", "Preferences"),
        ("setcontrol", "Live control settings", "Preferences"),
        ("setmachine", "Machine & pairing", "Preferences"),
        ("setintegrations", "Integrations", "Preferences"),
        ("setprivacy", "Privacy & permissions", "Preferences"),
        ("setapp", "App & diagnostics", "Preferences"),
        ("setaccount", "Profile & devices", "Preferences"),
        ("themes", "Theme", "Preferences"),
        ("binding", "Edit shortcut", "Preferences"),
        ("help", "Keyboard guide", "Reference"),
        ("docs", "Documentation", "Reference"),
        ("components", "Component library", "Reference"),
        ("buttons", "Actions & feedback", "Reference"),
        ("inputs", "Inputs & selectors", "Reference"),
        ("recovery", "Loading & recovery", "Reference"),
        ("overlays", "Overlays & sheets", "Reference"),
        ("composers", "Composer states", "Reference"),
        ("motion", "Type & motion", "Reference"),
        ("blocks", "Transcript blocks", "Reference"),
        ("charts", "Signals & charts", "Reference"),
        ("farewell", "Session closed", "Reference"),
    ];
    const SETS: &[(&str, &[&str])] = &[
        (
            "Actions & feedback",
            &[
                "Primary action",
                "Secondary action",
                "Destructive action",
                "Success",
                "Waiting",
                "Disabled",
                "Error",
            ],
        ),
        (
            "Inputs & selectors",
            &[
                "Text field",
                "Search",
                "Single selection",
                "Multi-select",
                "Switch",
                "Dropdown",
                "Validation",
            ],
        ),
        (
            "Loading & recovery",
            &[
                "Initial load",
                "Empty",
                "Pending",
                "Stale",
                "Interrupted",
                "Offline",
                "Restored",
            ],
        ),
        (
            "Overlays & sheets",
            &[
                "Command search",
                "Decision",
                "Confirm",
                "Form",
                "Context",
                "Image",
            ],
        ),
        (
            "Composer states",
            &[
                "Idle",
                "Editing",
                "With file",
                "Queue",
                "Running",
                "Failure",
                "Draft saved",
            ],
        ),
        (
            "Type & motion",
            &[
                "Title",
                "Secondary",
                "Active",
                "Complete",
                "Metadata",
                "Reduced motion",
            ],
        ),
        (
            "Transcript blocks",
            &[
                "User",
                "Reply",
                "Tool group",
                "Change",
                "Citation",
                "Agent",
                "Failure",
            ],
        ),
        (
            "Signals & charts",
            &[
                "Budget",
                "Waveform",
                "Event line",
                "Work tree",
                "Offline",
                "Time range",
            ],
        ),
    ];
    const SETTINGS: &[&str] = &[
        "Appearance",
        "Workspace",
        "Notifications",
        "Keyboard shortcuts",
        "Office layout",
        "Models & providers",
        "Agents & skills",
        "Voice & audio",
        "Meeting defaults",
        "Live control settings",
        "Machine & pairing",
        "Integrations",
        "Privacy & permissions",
        "App & diagnostics",
        "Profile & devices",
    ];

    fn start(selection: Selection) -> App {
        let directory = std::env::temp_dir()
            .join(crate::launch::random_hex().unwrap())
            .join("detail-check");
        let mut app = App::new(
            Location {
                directory: directory.to_string_lossy().into_owned(),
                workspace_id: None,
            },
            selection,
        );
        app.apply_settings(Settings::with(
            json!({"theme":{"mode":"dark"},"animations":false}),
        ));
        app.draft.insert(DRAFT);
        app
    }

    fn home() -> App {
        start(Selection::Home)
    }

    fn opening() -> App {
        start(Selection::Exact(crate::session::new_id("ses").unwrap()))
    }

    #[track_caller]
    fn grid(app: &App, size: (usize, usize)) -> Grid {
        let frame = view::frame(app, size);
        if let Some((x, y)) = frame.cursor {
            assert!(
                usize::from(x) < size.0 && usize::from(y) < size.1,
                "cursor outside {size:?}: {x},{y}"
            );
        }
        let grid = testing::grid(&frame);
        assert_eq!((grid.width, grid.height), size);
        grid
    }

    #[track_caller]
    fn at(grid: &Grid, x: usize, y: usize, label: &str) {
        let actual: String = grid.row(y)[x..x + cell_width(label)]
            .iter()
            .map(|cell| cell.symbol())
            .collect();
        assert_eq!(
            actual, label,
            "painted position ({x},{y}) at {}×{}",
            grid.width, grid.height
        );
    }

    #[track_caller]
    fn heading(app: &App, title: &str, size: (usize, usize)) -> Vec<String> {
        let result = grid(app, size).rows();
        assert!(
            !result.iter().any(|line| line.contains("ALL SCREENS")),
            "{title} did not replace the finder"
        );
        if title == "New session" {
            assert!(result[1].trim_start().starts_with("▚▞  YCoding"));
            assert!(result.iter().any(|r| r.contains("Start a conversation")));
            assert!(!result.iter().any(|r| r.contains("WORKSPACE")));
            return result;
        }
        if title == "Team & shells" && app.id.is_some() {
            assert!(app.inspecting());
            assert!(
                result
                    .iter()
                    .any(|r| r.contains(title) && r.contains("Esc Close"))
            );
            assert!(
                result
                    .iter()
                    .any(|r| r.contains("Active ") && r.contains("Finished "))
            );
            assert!(result.iter().any(|r| r.contains("Find a task")));
            assert!(result.iter().any(|r| r.contains("Finished")));
            assert!(app.page_spots.borrow().is_empty());
            return result;
        }
        let (_, line) = result[1].rsplit_once(" / ").unwrap_or_else(|| {
            panic!(
                "expected {title} in the header at {size:?}; observed {:?}",
                result[1]
            )
        });
        assert!(
            line.strip_prefix(title)
                .is_some_and(|rest| rest.starts_with(' ')),
            "expected {title} at {size:?}; observed {:?}",
            result[1]
        );
        result
    }

    #[track_caller]
    fn local(app: &mut App, key: Key, size: (usize, usize)) {
        assert!(
            matches!(app.edit(key.clone(), size), Action::None),
            "{key:?} was not a local input"
        );
    }

    fn service_read(request: &Request) -> bool {
        use crate::controls::Topic;
        match request {
            Request::KeepAwakeGet
            | Request::IsolatedBrowser(_)
            | Request::Remote(_, None)
            | Request::Telemetry
            | Request::Diagnostics
            | Request::Plugins(_)
            | Request::Monitoring(_)
            | Request::QuotaRefreshGet(_)
            | Request::Dots(_, DotsOp::Read)
            | Request::Server
            | Request::Connect(crate::connect::Request::Load) => true,
            Request::Controls(job) => matches!(
                job.topic,
                Topic::Recaps
                    | Topic::Recap
                    | Topic::Grants
                    | Topic::Saved
                    | Topic::Defaults
                    | Topic::Switches
            ),
            _ => false,
        }
    }

    #[track_caller]
    fn navigation(action: Action, title: &str) {
        use crate::{composer, dot_thread, drafting, files, history, operations, usage};
        let allowed = match action {
            Action::None
            | Action::List
            | Action::SideSessions
            | Action::Models
            | Action::Autonomy
            | Action::Terminals
            | Action::DecisionHistory
            | Action::Shells
            | Action::Changes
            | Action::Projects
            | Action::Mcp
            | Action::Integrations
            | Action::Skills(_)
            | Action::Workspaces(_)
            | Action::ContextCompactions(..)
            | Action::ContextHistory(..)
            | Action::History(history::Op::Diff { .. })
            | Action::Operations(operations::Request::Load { .. })
            | Action::Composer(
                composer::Op::Tasks { .. }
                | composer::Op::TaskCache { .. }
                | composer::Op::SideChats { .. }
                | composer::Op::SideThread { .. },
            )
            | Action::Drafting(
                drafting::Op::Skills(_)
                | drafting::Op::Directories { .. }
                | drafting::Op::TaskCosts { .. },
            )
            | Action::DotThread(
                dot_thread::Op::ListThreads
                | dot_thread::Op::Load { .. }
                | dot_thread::Op::ReadRequests { .. },
            ) => true,
            Action::Service(requests) => requests.iter().all(service_read),
            Action::Usage(requests) => requests.iter().all(|request| {
                matches!(
                    request,
                    usage::Request::Dashboard { refresh: false, .. }
                        | usage::Request::Report { .. }
                        | usage::Request::Stats { .. }
                        | usage::Request::Chart { .. }
                        | usage::Request::Incidents { .. }
                        | usage::Request::Recent { .. }
                        | usage::Request::Guidance { clear: false, .. }
                )
            }),
            Action::Files(files::Op::Call { operation, .. }) => matches!(
                operation,
                "fs.list" | "session.artifact.list" | "session.subagent.list"
            ),
            _ => false,
        };
        assert!(
            allowed,
            "opening {title} must not submit, start, toggle, copy, write, reveal, switch Sessions or quit"
        );
    }

    #[track_caller]
    fn find(app: &mut App, title: &str) {
        local(app, Key::Function(2, false), WIDE);
        for letter in title.chars() {
            local(app, Key::Char(letter), WIDE);
        }
        let finder = grid(app, WIDE);
        at(&finder, 43, 9, "ALL SCREENS");
        let index = (14..38)
            .position(|row| {
                let text: String = finder.row(row)[43..98]
                    .iter()
                    .map(|cell| cell.symbol())
                    .collect();
                text.strip_prefix(title)
                    .is_some_and(|rest| rest.starts_with("  "))
            })
            .unwrap_or_else(|| panic!("{title} is not a visible search result"));
        for _ in 0..index {
            local(app, Key::Down, WIDE);
        }
        let shown = grid(app, WIDE);
        at(&shown, 41, 14 + index, "▌");
        at(&shown, 43, 14 + index, title);
        navigation(app.edit(Key::Enter, WIDE), title);
    }

    #[track_caller]
    fn down(app: &mut App, count: usize, size: (usize, usize)) {
        for _ in 0..count {
            local(app, Key::Down, size);
        }
    }

    #[track_caller]
    fn tap(app: &mut App, col: usize, row: usize, size: (usize, usize), title: &str) {
        local(app, Key::MouseDown { col, row }, size);
        navigation(app.edit(Key::Click { col, row }, size), title);
    }

    #[test]
    fn open_from_home_does_not_act() {
        assert_eq!(DETAILS.len(), 153);
        for (index, &(id, title, group)) in DETAILS.iter().enumerate() {
            let mut app = home();
            let settings = app.settings.snapshot();
            let location = app.location.clone();
            local(&mut app, Key::Function(2, false), WIDE);
            down(&mut app, index + 4, WIDE);
            let finder = grid(&app, WIDE);
            let row = (14..38)
                .find(|&y| finder.row(y)[41].symbol() == "▌")
                .unwrap_or_else(|| panic!("no finder selection for {id}"));
            at(&finder, 43, row, title);
            navigation(app.edit(Key::Enter, WIDE), title);
            let screen = grid(&app, WIDE);
            at(&screen, 37, 1, &format!("{group} / {title}"));
            assert!(
                (4..44).any(|y| screen.row(y)[37..164]
                    .iter()
                    .any(|c| !c.symbol().trim().is_empty())),
                "empty page for {id}"
            );
            assert_eq!(app.settings.snapshot(), settings, "{id}");
            assert_eq!(app.location, location, "{id}");
            assert!(app.id.is_none(), "{id} selected a Session");
            assert_eq!(app.draft.text(), DRAFT, "{id}");
            assert!(!app.voice.is_active(), "{id} started audio");
            assert!(
                !crate::interaction::take_listen(&mut app),
                "{id} opened control"
            );
            assert_eq!(crate::interaction::take_browse(&mut app), None, "{id}");
        }
    }

    #[test]
    fn route_survives_resize_and_back() {
        for &(id, title, _) in DETAILS {
            let mut app = opening();
            let session = app.id.clone();
            let before = grid(&app, WIDE).rows()[1].clone();
            let settings = app.settings.snapshot();
            find(&mut app, title);
            for size in [WIDE, COMPACT, (118, 32), (119, 31), (119, 32), WIDE] {
                let rows = heading(&app, title, size);
                assert!(
                    if id == "team" {
                        rows.iter()
                            .any(|r| r.contains("Details") && r.contains("Esc Close"))
                    } else {
                        rows[size.1 - 3].contains("F1 Keys")
                            && rows[size.1 - 2].chars().skip(39).all(char::is_whitespace)
                    },
                    "missing navigation help or extra controls on {id} at {size:?}"
                );
                assert_eq!(app.id, session, "{id}");
                assert_eq!(app.draft.text(), DRAFT, "{id}");
            }
            navigation(app.edit(Key::Escape, WIDE), title);
            assert_eq!(grid(&app, WIDE).rows()[1], before, "back from {id}");
            assert_eq!(app.id, session, "back from {id}");
            assert_eq!(app.draft.text(), DRAFT, "back from {id}");
            assert_eq!(app.settings.snapshot(), settings, "back from {id}");
        }
    }

    #[test]
    fn a_missing_target_is_explained_before_the_user_chooses_a_session() {
        for id in [
            "manage",
            "rename",
            "fork",
            "newfork",
            "share",
            "move",
            "export",
            "find",
            "message",
            "suggest",
            "side",
            "btw",
            "pending",
            "retry",
            "goal",
            "terminal",
            "subagents",
            "agent",
            "shellarchive",
            "shell",
            "tool",
            "changes",
            "artifacts",
            "artifact",
            "image",
            "answer",
            "undo",
            "reviews",
            "decisions",
            "approve",
            "guard",
            "question",
            "form",
            "settled",
            "delete",
            "unlink",
            "discard",
            "stop",
            "restore",
            "control",
            "browser",
            "context",
            "recall",
            "memory",
            "summary",
            "sessionSkills",
        ] {
            let mut app = home();
            let title = DETAILS.iter().find(|item| item.0 == id).unwrap().1;
            find(&mut app, title);
            let rows = heading(&app, title, WIDE);
            assert!(
                rows[4..44]
                    .iter()
                    .any(|line| line.contains("Choose a Session")),
                "{title} hides the chooser"
            );
            navigation(app.edit(Key::Enter, WIDE), title);
            heading(&app, "Choose a Session", WIDE);
            assert!(app.id.is_none());
            navigation(app.edit(Key::Escape, WIDE), title);
            heading(&app, title, WIDE);
            assert!(app.id.is_none());
            assert_eq!(app.draft.text(), DRAFT);
        }
    }

    #[test]
    fn pages_use_the_same_reservations_as_the_painted_index() {
        for (size, expected) in [
            (WIDE, (37, 4, 127, 40)),
            (COMPACT, (2, 4, 76, 16)),
            ((110, 36), (2, 4, 106, 28)),
            ((111, 36), (4, 4, 103, 28)),
            ((118, 32), (4, 4, 110, 24)),
            ((119, 31), (4, 4, 111, 23)),
            ((119, 32), (29, 4, 86, 24)),
            ((220, 56), (43, 4, 173, 48)),
        ] {
            assert_eq!(crate::dialog::page_geometry(size), expected, "{size:?}");
        }
    }
    #[test]
    fn collection_uses_scoped_controls() {
        assert_eq!(SETS.len(), 8);
        assert_eq!(SETS.iter().map(|(_, items)| items.len()).sum::<usize>(), 53);
        for (set, &(title, examples)) in SETS.iter().enumerate() {
            let mut app = home();
            let original = app.settings.snapshot();
            navigation(app.run(Command::ComponentStates), "Component library");
            let library = grid(&app, WIDE);
            at(&library, 37, 1, "Reference / Component library");
            at(&library, 39, 8 + set * 2, title);
            down(&mut app, set, WIDE);
            at(&grid(&app, WIDE), 37, 8 + set * 2, "▌");
            local(&mut app, Key::Enter, WIDE);
            for (size, left, stride) in [
                (WIDE, 37, 4),
                (COMPACT, 2, if examples.len() == 6 { 2 } else { 1 }),
            ] {
                heading(&app, title, size);
                let page = grid(&app, size);
                at(
                    &page,
                    left,
                    4,
                    &format!("Components   /   {:02} of 08", set + 1),
                );
                for (ordinal, &label) in examples.iter().enumerate() {
                    let y = 7 + ordinal * stride;
                    at(&page, left + 2, y, label);
                    let content: String = page.row(y)[left + 27..size.0 - 4]
                        .iter()
                        .map(|cell| cell.symbol())
                        .collect();
                    assert!(!content.trim().is_empty(), "empty {title} example: {label}");
                }
                at(&page, left, size.1 - 5, "←  Previous set");
                at(
                    &page,
                    if size == WIDE { 152 } else { 66 },
                    size.1 - 5,
                    "Next set  →",
                );
            }
            local(&mut app, Key::Escape, WIDE);
            at(&grid(&app, WIDE), 37, 8 + set * 2, "▌");
            assert!(app.id.is_none());
            assert_eq!(app.settings.snapshot(), original);
            assert_eq!(app.draft.text(), DRAFT);
        }
    }

    #[test]
    fn collection_edges_and_scroll_restore_the_exact_live_selection() {
        for (size, x, last, next, previous, sets) in
            [(WIDE, 37, 100, 152, 37, 153), (COMPACT, 2, 77, 66, 2, 67)]
        {
            let mut app = home();
            navigation(app.run(Command::ComponentStates), "Component library");
            let library = grid(&app, size);
            at(&library, x + 2, 8, "Actions & feedback");
            tap(&mut app, last, 8, size, "Actions & feedback");
            heading(&app, "Actions & feedback", size);
            tap(&mut app, previous, size.1 - 5, size, "Signals & charts");
            heading(&app, "Signals & charts", size);
            tap(&mut app, next + 10, size.1 - 5, size, "Actions & feedback");
            heading(&app, "Actions & feedback", size);
            tap(&mut app, sets, 4, size, "Component library");
            heading(&app, "Component library", size);
            local(&mut app, Key::End, size);
            let bottom = grid(&app, size);
            let row = if size == WIDE { 22 } else { 18 };
            at(&bottom, x, row, "▌ Signals & charts");
            local(&mut app, Key::Enter, size);
            heading(&app, "Signals & charts", size);
            local(&mut app, Key::Escape, size);
            at(&grid(&app, size), x, row, "▌ Signals & charts");
            local(&mut app, Key::Home, size);
            at(&grid(&app, size), x, 8, "▌ Actions & feedback");
            assert_eq!(app.draft.text(), DRAFT);
        }
    }

    #[test]
    fn activating_samples_never_changes_a_session_or_dispatches_a_command() {
        for &(title, labels) in SETS {
            for (index, &label) in labels.iter().enumerate() {
                let mut app = home();
                let previous = app.settings.snapshot();
                find(&mut app, title);
                down(&mut app, index, WIDE);
                let before = grid(&app, WIDE);
                at(&before, 39, 7 + 4 * index, label);
                local(&mut app, Key::Enter, WIDE);
                assert!(app.id.is_none(), "{title}: {label}");
                assert_eq!(app.draft.text(), DRAFT, "{title}: {label}");
                assert_eq!(app.settings.snapshot(), previous, "{title}: {label}");
                assert!(!app.voice.is_active());
                assert!(!crate::interaction::take_listen(&mut app));
                assert_eq!(crate::interaction::take_browse(&mut app), None);
                if title == "Overlays & sheets" {
                    let after = grid(&app, WIDE);
                    assert_ne!(before.rows(), after.rows(), "{label} did not open");
                    local(&mut app, Key::Escape, WIDE);
                    assert_eq!(
                        grid(&app, WIDE).rows(),
                        before.rows(),
                        "{label} failed to restore the specimen"
                    );
                }
            }
        }
    }

    #[test]
    fn the_settings_directory_opens_each_page_and_returns_to_its_row() {
        assert_eq!(SETTINGS.len(), 15);
        for (index, &title) in SETTINGS.iter().enumerate() {
            let mut app = home();
            let settings = app.settings.snapshot();
            navigation(app.run(Command::Settings), "Settings");
            let list = grid(&app, WIDE);
            at(&list, 37, 1, "Preferences / Settings");
            at(&list, 39, 8 + 2 * index, title);
            down(&mut app, index, WIDE);
            at(&grid(&app, WIDE), 37, 8 + 2 * index, "▌");
            navigation(app.edit(Key::Enter, WIDE), title);
            heading(&app, title, WIDE);
            heading(&app, title, COMPACT);
            navigation(app.edit(Key::Escape, COMPACT), title);
            heading(&app, "Settings", COMPACT);
            let restored = grid(&app, WIDE);
            at(&restored, 37, 8 + 2 * index, "▌");
            at(&restored, 39, 8 + 2 * index, title);
            assert_eq!(app.settings.snapshot(), settings);
            assert_eq!(app.draft.text(), DRAFT);
        }
    }

    #[test]
    fn selection_paints_one_row_and_two_line_entries_keep_both_hits() {
        for row in [20, 21] {
            let mut app = home();
            find(&mut app, "Documentation");
            let shown = grid(&app, WIDE);
            at(&shown, 39, 20, "Meeting setup");
            tap(&mut app, 100, row, WIDE, "Audio source");
            heading(&app, "Audio source", WIDE);
            navigation(app.edit(Key::Escape, WIDE), "Documentation");
            let doc = grid(&app, WIDE);
            at(&doc, 37, 20, "▌ Meeting setup");
            at(&doc, 37, 21, "▌");
            assert_eq!(doc.row(20)[99].bg, doc.row(21)[99].bg);
            assert_ne!(doc.row(20)[99].bg, doc.row(22)[99].bg);
            assert_eq!(app.draft.text(), DRAFT);
        }
        let mut app = home();
        navigation(app.run(Command::Settings), "Settings");
        let page = grid(&app, WIDE);
        at(&page, 37, 8, "▌ Appearance");
        let selected = iocraft::Color::Rgb {
            r: 38,
            g: 40,
            b: 53,
        };
        assert_eq!(
            page.row(8)[37].fg,
            iocraft::Color::Rgb {
                r: 115,
                g: 227,
                b: 189
            }
        );
        for col in 37..101 {
            assert_eq!(page.row(8)[col].bg, selected, "{col}");
        }
        for (col, row) in [(36, 8), (101, 8), (37, 7), (37, 9)] {
            assert_ne!(page.row(row)[col].bg, selected, "{col},{row}");
            tap(&mut app, col, row, WIDE, "Settings");
            heading(&app, "Settings", WIDE);
        }
        tap(&mut app, 100, 8, WIDE, "Appearance");
        heading(&app, "Appearance", WIDE);
        assert_eq!(app.draft.text(), DRAFT);
    }

    #[test]
    fn page_wheel_and_rebound_selection_use_the_painted_action() {
        let mut app = home();
        app.apply_settings(Settings::with(json!({"animations":false,"keybinds":{"dialog.select.next":"ctrl+k","dialog.select.submit":"ctrl+t"}})));
        navigation(app.run(Command::ComponentStates), "Component library");
        at(&grid(&app, COMPACT), 2, 8, "▌ Actions & feedback");
        local(
            &mut app,
            Key::Wheel {
                up: false,
                row: 10,
                col: 28,
            },
            COMPACT,
        );
        at(&grid(&app, COMPACT), 2, 10, "▌ Inputs & selectors");
        local(
            &mut app,
            Key::Wheel {
                up: true,
                row: 10,
                col: 28,
            },
            COMPACT,
        );
        at(&grid(&app, COMPACT), 2, 8, "▌ Actions & feedback");
        local(&mut app, Key::Down, COMPACT);
        local(&mut app, Key::Enter, COMPACT);
        at(&grid(&app, COMPACT), 2, 8, "▌ Actions & feedback");
        local(&mut app, Key::Ctrl('k'), COMPACT);
        at(&grid(&app, COMPACT), 2, 10, "▌ Inputs & selectors");
        local(&mut app, Key::Ctrl('t'), COMPACT);
        heading(&app, "Inputs & selectors", COMPACT);
        assert_eq!(app.draft.text(), DRAFT);
    }

    #[test]
    fn a_write_changes_only_the_selected_preference_and_survives_reopen() {
        use std::{fs, path::PathBuf};
        struct Directory(PathBuf);
        impl Drop for Directory {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let mut app = home();
        let path = std::env::temp_dir().join(crate::launch::random_hex().unwrap());
        fs::create_dir(&path).unwrap();
        let folder = Directory(path);
        let file = folder.0.join("cli.json");
        let original = json!({"theme":{"mode":"dark"},"animations":false,"mouse":true});
        fs::write(&file, original.to_string()).unwrap();
        app.apply_settings(Settings::read(Some(file.clone())));
        find(&mut app, "Appearance");
        let list = grid(&app, COMPACT);
        at(&list, 4, 12, "Motion");
        assert_eq!(Settings::read(Some(file.clone())).snapshot(), original);
        tap(&mut app, 7, 12, COMPACT, "Appearance");
        let mut expected = original.clone();
        expected["animations"] = json!(true);
        assert_eq!(Settings::read(Some(file.clone())).snapshot(), expected);
        navigation(app.edit(Key::Escape, COMPACT), "Appearance");
        let mut reopened = home();
        reopened.apply_settings(Settings::read(Some(file.clone())));
        find(&mut reopened, "Appearance");
        down(&mut reopened, 2, COMPACT);
        local(&mut reopened, Key::Enter, COMPACT);
        assert_eq!(Settings::read(Some(file.clone())).snapshot(), original);
        fs::rename(&file, folder.0.join("original.json")).unwrap();
        fs::create_dir(&file).unwrap();
        local(&mut reopened, Key::Enter, COMPACT);
        assert_eq!(
            reopened.settings.snapshot(),
            original,
            "failed write changed the active setting"
        );
        let notice = grid(&reopened, COMPACT).rows().join("\n").to_lowercase();
        assert!(
            notice.contains("could not")
                || notice.contains("failed")
                || notice.contains("not saved"),
            "the setting write error was not visible"
        );
        assert_eq!(reopened.draft.text(), DRAFT);
    }

    #[test]
    fn help_exposes_the_effective_keys_and_returns_from_search() {
        let mut app = home();
        app.apply_settings(Settings::with(json!({"keybinds":{"view_board":"f9"}})));
        navigation(app.run(Command::Help), "Keyboard guide");
        let guide = grid(&app, WIDE);
        at(&guide, 37, 1, "Reference / Keyboard guide");
        for (i, name) in [
            "All screens",
            "Chat",
            "Board",
            "Timeline",
            "Meetings",
            "Next action",
            "Return",
            "Toggle sidebar",
            "Fold or restore landscape",
            "Pause landscapes",
            "New conversation",
            "Return to Chat",
            "Recorded searches",
            "Team & shells",
            "Usage",
            "Terminal graphics",
            "Commands",
            "Keyboard shortcuts",
        ]
        .iter()
        .enumerate()
        {
            at(&guide, 39, 8 + i * 2, name);
        }
        let board: String = guide.row(12)[37..101].iter().map(|c| c.symbol()).collect();
        assert!(board.to_lowercase().contains("f9"), "{board}");
        assert!(!board.to_lowercase().contains("f4"), "{board}");
        local(&mut app, Key::Enter, WIDE);
        at(&grid(&app, WIDE), 43, 9, "ALL SCREENS");
        local(&mut app, Key::Escape, WIDE);
        heading(&app, "Keyboard guide", WIDE);
        local(&mut app, Key::End, WIDE);
        navigation(app.edit(Key::Enter, WIDE), "Keyboard shortcuts");
        heading(&app, "Keyboard shortcuts", WIDE);
        assert_eq!(app.draft.text(), DRAFT);
    }

    #[test]
    fn shortcuts_show_separate_effective_commands_and_screen_bindings() {
        let mut app = home();
        app.apply_settings(Settings::with(
            json!({"keybinds":{"command_list":"f12","command_search":"f11"}}),
        ));
        navigation(app.show_destination("setshortcuts"), "Keyboard shortcuts");
        for (label, chord) in [("All screens", "F12"), ("Commands", "F11")] {
            let rows = heading(&app, "Keyboard shortcuts", WIDE);
            let row = rows[4..44]
                .iter()
                .find(|line| line.contains(label) && line.contains(chord))
                .unwrap();
            let col = cell_width(&row[..row.find(label).unwrap()]);
            let at = rows.iter().position(|line| line == row).unwrap();
            tap(&mut app, col, at, WIDE, label);
            let result = grid(&app, WIDE).rows().join("\n");
            assert_eq!(
                result.contains("ALL SCREENS"),
                label == "All screens",
                "{result}"
            );
            if label == "Commands" {
                assert!(result.contains("Commands"), "{result}");
            }
            local(&mut app, Key::Escape, WIDE);
            heading(&app, "Keyboard shortcuts", WIDE);
        }
        crate::controls::open_page(&mut app, crate::pages::PageId::Shortcuts);
        let rows = grid(&app, WIDE).rows();
        for (label, chord) in [("All screens", "F12"), ("Commands", "F11")] {
            assert!(
                rows.iter()
                    .any(|line| line.contains(label) && line.contains(chord)),
                "{rows:?}"
            );
        }
        assert_eq!(app.draft.text(), DRAFT);
    }

    #[test]
    fn older_tool_call_survives_reordering_and_never_redirects_on_eviction() {
        let mut app = opening();
        let session = app.id.clone().unwrap();
        let tool = |id: &str, text: &str| json!({"id":id,"type":"tool","name":"read","state":{"status":"completed","content":[{"type":"text","text":text}]}});
        let read = |app: &mut App, seq: u64, messages: serde_json::Value| {
            app.transcript.latest(&session,"origin",json!({"sourceEpoch":"origin","watermark":{"aggregateID":session,"seq":seq},"session":{"id":session},"messages":messages})).unwrap();
        };
        let first = json!({"type":"assistant","id":"msg_a","content":[tool("p0","sibling"),tool("p1","selected output")]});
        let second = json!({"type":"assistant","id":"msg_b","content":[tool("p1","newer output")]});
        let third = json!({"type":"assistant","id":"msg_c","content":[tool("p1","newest output")]});
        read(&mut app, 1, json!([first, second]));
        navigation(app.run(Command::Tool(Kind::ToolDetails)), "Tool details");
        local(&mut app, Key::End, WIDE);
        local(&mut app, Key::Enter, WIDE);
        read(&mut app, 2, json!([first, second, third]));
        let body = heading(&app, "Tool details", COMPACT)[4..20].join("\n");
        assert!(
            body.contains("selected output")
                && !body.contains("newer output")
                && !body.contains("sibling"),
            "{body}"
        );
        local(&mut app, Key::Home, COMPACT);
        assert!(
            matches!(app.edit(Key::Enter,COMPACT),Action::Copy(text) if text=="selected output")
        );
        read(
            &mut app,
            3,
            json!([{"type":"assistant","id":"msg_a","content":[tool("p0","sibling")]},second,third]),
        );
        let missing = heading(&app, "Tool details", WIDE)[4..44].join("\n");
        assert!(
            missing.contains("no longer loaded")
                && !missing.contains("output")
                && !missing.contains("sibling"),
            "{missing}"
        );
        local(&mut app, Key::Enter, WIDE);
        read(&mut app, 4, json!([first, second, third]));
        local(&mut app, Key::End, WIDE);
        local(&mut app, Key::Enter, WIDE);
        let newer = heading(&app, "Tool details", WIDE)[4..44].join("\n");
        assert!(
            newer.contains("newer output") && !newer.contains("newest output"),
            "{newer}"
        );
        assert_eq!(app.draft.text(), DRAFT);
    }

    #[test]
    fn decision_search_opens_only_the_chosen_request_without_preselecting_an_answer() {
        let mut app = opening();
        let id = app.id.clone().unwrap();
        app.bind_connection(app.location.clone(), "runtime");
        app.online = true;
        app.fresh = true;
        app.transcript.info = json!({"id":id,"location":{"directory":app.location.directory}});
        let request = |key: &str| {
            crate::decision::Pending::parse(crate::decision::Kind::Permission, &id, &json!({"id":key,"rootSessionID":id,"sessionID":id,"action":"edit","resources":["src/lib.rs"],"revision":1})).unwrap()
        };
        app.decisions = vec![request("first"), request("second")];
        navigation(app.show_destination("approve"), "Allow this edit?");
        local(&mut app, Key::Down, WIDE);
        app.decisions.reverse();
        local(&mut app, Key::Enter, WIDE);
        let draft = app.decision_draft.as_ref().expect("review a request");
        assert_eq!(draft.request.identity.id(), "second");
        assert_eq!(draft.selected, None);
        assert_eq!(app.decisions.len(), 2);
        assert_eq!(app.draft.text(), DRAFT);
    }

    #[test]
    fn compact_menu_keys_do_not_generate_or_replace_a_prompt() {
        for (index, (label, title)) in [
            ("Edit prompt", "Draft editor"),
            ("Attach", "Attach context"),
            ("Generate prompt", "Generate prompt"),
            ("Side chat", "Side chats"),
            ("Stashed drafts", "Stashed drafts"),
            ("Goal", "Autonomous goal"),
            ("Meeting actions", "Meeting controls"),
            ("Voice actions", "Voice controls"),
        ]
        .into_iter()
        .enumerate()
        {
            let mut app = opening();
            find(&mut app, "More tools");
            down(&mut app, index, COMPACT);
            let rows = heading(&app, "More tools", COMPACT);
            assert!(
                rows[4..20]
                    .iter()
                    .any(|line| line.contains(&format!("▌ {label}"))),
                "no selection for {label}"
            );
            navigation(app.edit(Key::Enter, COMPACT), title);
            heading(&app, title, COMPACT);
            assert_eq!(app.draft.text(), DRAFT);
            assert!(!app.voice.is_active());
            navigation(app.edit(Key::Escape, COMPACT), title);
            at(&grid(&app, WIDE), 37, 8 + 2 * index, "▌");
            at(&grid(&app, WIDE), 39, 8 + 2 * index, label);
            assert_eq!(app.draft.text(), DRAFT);
        }
    }

    #[test]
    fn attaching_context_does_not_consume_the_tracked_draft() {
        let mut app = opening();
        find(&mut app, "Attach context");
        let list = grid(&app, WIDE);
        for (index, label) in [
            "Workspace files",
            "Image",
            "Artifact",
            "Mention",
            "Paste text",
        ]
        .iter()
        .enumerate()
        {
            at(&list, 39, 8 + 4 * index, label);
        }
        tap(&mut app, 42, 21, WIDE, "Mention");
        heading(&app, "Mention", WIDE);
        assert_eq!(app.draft.text(), DRAFT);
        navigation(app.edit(Key::Escape, WIDE), "Attach context");
        at(&grid(&app, WIDE), 37, 20, "▌ Mention");
        assert_eq!(app.draft.text(), DRAFT);
    }

    #[test]
    fn the_draft_editor_keeps_paste_and_escape_in_the_top_layer() {
        let mut app = home();
        find(&mut app, "Draft editor");
        let editor = grid(&app, COMPACT);
        at(&editor, 2, 8, "▌ Prompt");
        local(&mut app, Key::Enter, COMPACT);
        local(&mut app, Key::End, COMPACT);
        local(&mut app, Key::Paste(" /:?\nภาษาไทย 🧑‍🔧".into()), COMPACT);
        local(&mut app, Key::Backspace, COMPACT);
        let resized = grid(&app, WIDE);
        assert!(resized.rows().iter().any(|row| row.contains("ภาษาไทย")));
        local(&mut app, Key::Escape, WIDE);
        heading(&app, "Draft editor", WIDE);
        local(&mut app, Key::Escape, WIDE);
        heading(&app, "New session", WIDE);
        assert_eq!(app.draft.text(), format!("{DRAFT} /:?\nภาษาไทย "));
        assert!(app.id.is_none());
    }

    #[test]
    fn private_preview_defaults_to_local_only_and_no_implicit_artifacts() {
        for size in [WIDE, COMPACT] {
            let mut app = opening();
            let session = app.id.clone();
            navigation(app.run(Command::Share), "Share session");
            let rows = heading(&app, "Share session", size);
            let stride = if size == WIDE { 4 } else { 2 };
            assert!(rows[8].contains("Visibility") && rows[8].contains("Private"));
            assert!(
                rows[8 + stride].contains("Include artifacts") && rows[8 + stride].contains("Off")
            );
            assert!(rows[8 + stride * 2].contains("Create preview"));
            assert!(!rows.iter().any(|row| row.contains("https://")
                || row.contains("Copied")
                || row.contains("Saved to")));
            down(&mut app, 2, size);
            local(&mut app, Key::Enter, size);
            assert!(grid(&app, size).rows().iter().any(|line| {
                let s = line.to_lowercase();
                s.contains("offline")
                    || s.contains("connect")
                    || s.contains("loading")
                    || s.contains("unavailable")
            }));
            assert_eq!(app.id, session);
            assert_eq!(app.draft.text(), DRAFT);
        }
    }

    #[test]
    fn exports_offer_three_explicit_formats_and_a_separate_attachment_action() {
        let mut app = opening();
        navigation(app.run(Command::Export), "Export transcript");
        for (size, stride) in [(COMPACT, 2), (WIDE, 4)] {
            let rows = heading(&app, "Export transcript", size);
            for (index, (label, suffix)) in [
                ("Markdown", ".md"),
                ("Plain text", ".txt"),
                ("Structured data", ".json"),
                ("Single attachment", "Choose"),
            ]
            .into_iter()
            .enumerate()
            {
                let row = &rows[8 + stride * index];
                assert!(
                    row.contains(label) && row.contains(suffix),
                    "missing {label} {suffix} at {size:?}: {row}"
                );
            }
            let text = rows.join("\n").to_lowercase();
            assert!(
                !text.contains("include thinking")
                    && !text.contains("include reasoning")
                    && !text.contains("include debug")
            );
        }
        local(&mut app, Key::Escape, WIDE);
        assert_eq!(app.draft.text(), DRAFT);
    }

    #[test]
    fn opening_a_target_without_verified_identity_cannot_arm_a_write() {
        for title in [
            "Delete session permanently?",
            "Remove from workspace?",
            "Stop this task?",
            "Restore three files?",
            "Allow this edit?",
            "Guardrail review",
            "Answer form",
            "Choose a target",
        ] {
            let mut app = opening();
            let id = app.id.clone();
            find(&mut app, title);
            let rows = heading(&app, title, COMPACT);
            let visible = rows[4..20].join("\n").to_lowercase();
            assert!(
                [
                    "loading",
                    "not loaded",
                    "unavailable",
                    "offline",
                    "connect",
                    "choose ",
                    "no ",
                    "waiting",
                    "not found",
                    "not available"
                ]
                .iter()
                .any(|&word| visible.contains(word)),
                "{title}: no explanation for the missing target"
            );
            navigation(app.edit(Key::Down, COMPACT), title);
            navigation(app.edit(Key::Enter, COMPACT), title);
            navigation(app.edit(Key::Repeat(Box::new(Key::Enter)), COMPACT), title);
            assert_eq!(app.id, id);
            assert_eq!(app.draft.text(), DRAFT);
        }
    }

    #[test]
    fn a_pressed_control_cannot_survive_an_epoch_change_or_a_drag() {
        let mut app = home();
        find(&mut app, "Component library");
        let (col, row) = (48, 12);
        at(&grid(&app, WIDE), 39, row, "Loading & recovery");
        local(&mut app, Key::MouseDown { col, row }, WIDE);
        app.bind_connection(app.location.clone(), "new-runtime");
        let before = grid(&app, WIDE).rows()[1].clone();
        local(&mut app, Key::Click { col, row }, WIDE);
        assert_eq!(grid(&app, WIDE).rows()[1], before);
        let mut app = home();
        find(&mut app, "Component library");
        grid(&app, WIDE);
        local(&mut app, Key::MouseDown { col, row }, WIDE);
        local(&mut app, Key::MouseDrag { col: col + 1, row }, WIDE);
        local(&mut app, Key::Click { col, row }, WIDE);
        heading(&app, "Component library", WIDE);
        tap(&mut app, col, row, WIDE, "Loading & recovery");
        heading(&app, "Loading & recovery", WIDE);
    }

    #[test]
    fn leave_is_centered_and_cancel_first_until_a_fresh_confirmation() {
        for (size, x, y) in [(WIDE, 62, 18), (COMPACT, 2, 6)] {
            let mut app = home();
            find(&mut app, "Leave YCoding?");
            let shown = grid(&app, size);
            at(&shown, x, y, "▌");
            at(&shown, x + 3, y + 1, "◇  Leave YCoding?");
            at(&shown, x + 3, y + 5, "▌ Cancel");
            at(&shown, x + 5, y + 7, "Leave");
            local(&mut app, Key::Enter, size);
            heading(&app, "New session", size);
            assert_eq!(app.draft.text(), DRAFT);
            find(&mut app, "Leave YCoding?");
            local(&mut app, Key::Down, size);
            local(&mut app, Key::Repeat(Box::new(Key::Enter)), size);
            heading(&app, "Leave YCoding?", size);
            assert!(matches!(app.edit(Key::Enter, size), Action::Quit));
            assert_eq!(app.draft.text(), DRAFT);
        }
    }

    #[test]
    fn meeting_source_and_voice_preferences_never_consent_on_entry() {
        let mut app = home();
        let settings = app.settings.snapshot();
        assert!(!crate::controls::capture_defaults(&app).1);
        find(&mut app, "Audio source");
        let rows = heading(&app, "Audio source", COMPACT);
        for (row, label) in [
            (8, "Meeting tab"),
            (10, "System audio"),
            (12, "Microphone"),
            (14, "Paste meeting link"),
        ] {
            assert!(
                rows[row].contains(label),
                "missing {label} in {}",
                rows[row]
            );
        }
        assert!(rows[12].contains("Off"));
        tap(&mut app, 8, 14, COMPACT, "Join meeting");
        heading(&app, "Join meeting", COMPACT);
        local(&mut app, Key::Escape, COMPACT);
        heading(&app, "Audio source", COMPACT);
        assert!(!crate::controls::capture_defaults(&app).1);
        assert!(!app.voice.is_active());
        assert_eq!(app.settings.snapshot(), settings);
        assert_eq!(app.draft.text(), DRAFT);
        let mut app = home();
        find(&mut app, "Voice controls");
        tap(&mut app, 42, 12, WIDE, "Voice & audio");
        heading(&app, "Voice & audio", WIDE);
        assert!(!app.voice.is_active());
        assert_eq!(app.settings.snapshot(), settings);
    }

    #[test]
    fn meeting_questions_without_a_room_never_become_a_chat_or_a_speech() {
        let mut app = opening();
        let id = app.id.clone();
        find(&mut app, "Ask about meeting");
        let body = heading(&app, "Ask about meeting", WIDE)[4..44]
            .join("\n")
            .to_lowercase();
        assert!(body.contains("meeting"));
        assert!(body.contains("private"));
        assert!(!body.contains("question sent") && !body.contains("recording now"));
        assert!(!app.voice.is_active());
        navigation(app.edit(Key::Escape, WIDE), "Ask about meeting");
        assert_eq!(app.draft.text(), DRAFT);
        assert_eq!(app.id, id);
    }

    #[test]
    fn missing_measurements_are_not_live_claims() {
        for (title, forbidden) in [
            (
                "Runtime monitor",
                &["0% CPU", "0 MiB", "6% CPU", "184 MiB"][..],
            ),
            ("Model costs", &["$0.00", "$8.42", "$3.62"]),
            ("Provider quotas", &["0% left", "64% left", "82% left"]),
            ("Context window", &["0% used", "32% used", "64k input"]),
            ("Live meeting", &["Recording now", "Release check-in"]),
            ("Shell output", &["18 / 24", "cargo test"]),
            ("Running tasks", &["Atlas", "Nova", "18 / 24"]),
        ] {
            let mut app = opening();
            find(&mut app, title);
            let body = heading(&app, title, WIDE)[4..44].join("\n");
            assert!(!body.trim().is_empty());
            for &needle in forbidden {
                assert!(
                    !body.contains(needle),
                    "{title} on a disconnected client claimed {needle}"
                );
            }
            let lowered = body.to_lowercase();
            assert!(
                [
                    "not reported",
                    "unreported",
                    "unknown",
                    "not loaded",
                    "not measured",
                    "loading",
                    "no ",
                    "not available",
                    "unavailable",
                    "offline",
                    "connect",
                    "choose ",
                    "waiting"
                ]
                .iter()
                .any(|&word| lowered.contains(word)),
                "{title} did not explain missing data"
            );
        }
    }

    #[test]
    fn existing_tool_entries_reach_the_same_headings_without_opening_an_editor() {
        for (kind, title) in [
            (Kind::Attach, "Attach context"),
            (Kind::Location, "Chat location"),
            (Kind::Manage, "Manage session"),
            (Kind::Goal, "Autonomous goal"),
            (Kind::Profile, "Model profile"),
            (Kind::ToolDetails, "Tool details"),
            (Kind::Recall, "Cue & Recall"),
            (Kind::SideChats, "Side chats"),
            (Kind::VoiceMenu, "Voice controls"),
            (Kind::MeetingMenu, "Meeting controls"),
        ] {
            let mut app = opening();
            let session = app.id.clone();
            navigation(app.run(Command::Tool(kind)), title);
            heading(&app, title, WIDE);
            navigation(app.edit(Key::Escape, WIDE), title);
            assert_eq!(app.id, session);
            assert_eq!(app.draft.text(), DRAFT);
        }
    }

    #[test]
    fn detail_selection_uses_the_same_cells_in_all_theme_modes() {
        let rgb = |color: u32| iocraft::Color::Rgb {
            r: (color >> 16) as u8,
            g: (color >> 8) as u8,
            b: color as u8,
        };
        for (mode, name, selected, accent, primary) in [
            ("dark", "ycoding", 0x262835, 0x73e3bd, 0xf2f2fa),
            ("light", "ycoding", 0xe4e4f2, 0x06614a, 0x191927),
            ("dark", "high-contrast", 0x282735, 0x86ffd5, 0xffffff),
            ("dark", "monochrome", 0x383838, 0xffffff, 0xffffff),
        ] {
            let mut app = home();
            app.apply_settings(Settings::with(json!({"theme":{"name":name,"mode":mode},"animations":false,"terminal":{"braille":false}})));
            navigation(app.run(Command::ComponentStates), "Component library");
            let frame = view::frame(&app, WIDE);
            let shown = testing::grid(&frame);
            at(&shown, 37, 8, "▌ Actions & feedback");
            assert_eq!(shown.row(8)[37].fg, rgb(accent), "{name} {mode}");
            assert_eq!(shown.row(8)[39].fg, rgb(primary), "{name} {mode}");
            assert_eq!(shown.row(8)[99].bg, rgb(selected), "{name} {mode}");
            let plain = testing::monochrome(&frame);
            at(&plain, 37, 8, "▌ Actions & feedback");
            assert!(
                plain
                    .rows()
                    .iter()
                    .all(|line| !line.chars().any(|c| matches!(c, '\u{2800}'..='\u{28ff}')))
            );
            local(&mut app, Key::Down, WIDE);
            let changed = grid(&app, WIDE);
            at(&changed, 37, 10, "▌ Inputs & selectors");
            assert_eq!(changed.row(10)[99].bg, rgb(selected), "{name} {mode}");
            assert_ne!(changed.row(8)[99].bg, rgb(selected), "{name} {mode}");
            assert_eq!(changed.rows(), grid(&app, WIDE).rows(), "{name} {mode}");
        }
    }

    #[test]
    fn credentials_permissions_and_updates_have_no_automatic_effect() {
        for title in [
            "Sign in",
            "Workspace invitation",
            "Manual sign-in",
            "Pair a device",
            "Connect integration",
            "Dots connection",
            "Autonomy",
            "Live control",
            "Privacy & permissions",
            "Remote connection",
            "Update YCoding",
            "Runtime recovery",
        ] {
            let mut app = home();
            let settings = app.settings.snapshot();
            let previous = app.updates.label();
            find(&mut app, title);
            let rows = heading(&app, title, WIDE);
            assert!(
                rows.iter().all(|row| !row.contains("http://")
                    && !row.contains("https://")
                    && !row.contains("@example.")
                    && !row.contains("Signed in as ")),
                "unexpected identity or connection on {title}"
            );
            navigation(app.edit(Key::Escape, WIDE), title);
            heading(&app, "New session", WIDE);
            assert!(app.id.is_none());
            assert_eq!(app.draft.text(), DRAFT);
            assert_eq!(app.settings.snapshot(), settings);
            assert_eq!(app.updates.label(), previous);
            assert!(!crate::interaction::take_listen(&mut app));
            assert_eq!(crate::interaction::take_browse(&mut app), None);
        }
    }

    #[test]
    fn the_settings_search_keeps_its_filter_across_a_detail_and_cancels_first() {
        let mut app = home();
        navigation(app.run(Command::Settings), "Settings");
        for c in "/notification".chars() {
            local(&mut app, Key::Char(c), COMPACT);
        }
        let rows = heading(&app, "Settings", COMPACT);
        assert!(rows[4..20].iter().any(|line| line.contains("notification")));
        assert!(
            rows[4..20]
                .iter()
                .any(|line| line.contains("▌ Notifications"))
        );
        assert!(
            !rows[4..20]
                .iter()
                .any(|line| line.contains("Office layout"))
        );
        navigation(app.edit(Key::Enter, COMPACT), "Notifications");
        heading(&app, "Notifications", WIDE);
        navigation(app.edit(Key::Escape, WIDE), "Settings");
        let returned = heading(&app, "Settings", COMPACT);
        assert_eq!(&returned[4..20], &rows[4..20]);
        local(&mut app, Key::Escape, COMPACT);
        let cleared = heading(&app, "Settings", COMPACT);
        assert!(
            cleared[4..20]
                .iter()
                .any(|line| line.contains("Office layout"))
        );
        assert_eq!(app.draft.text(), DRAFT);
    }
}
