use super::{Action, App, Modal};
use crate::{
    palette::Command,
    terminal::Key,
    tool_page::{Act, Kind, Page},
};

impl App {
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
        self.modal = Modal::Tool(Box::new(Page::open(kind)));
        if kind == Kind::Location {
            Action::List
        } else {
            Action::None
        }
    }

    pub(super) fn tool_key(&mut self, key: Key, size: (usize, usize)) -> Action {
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
            Some(Act::Manage(op)) => {
                self.modal = Modal::Tool(page);
                match crate::switcher::manage_active(self, op) {
                    crate::switcher::Next::Op(op) => Action::Manage(op),
                    _ => Action::None,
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
            Some(Act::Tab(tab)) => {
                page.cursor.tab = tab;
                self.modal = Modal::Tool(page);
                Action::None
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
            Some(Act::Mention) => self.edit(Key::Char('@'), size),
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
