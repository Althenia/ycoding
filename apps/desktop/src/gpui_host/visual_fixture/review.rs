use super::*;

struct Fixture {
    state: Rc<RefCell<Arc<State>>>,
    writes: Rc<RefCell<Vec<Intent>>>,
}

impl Application for Fixture {
    fn submit(&self, intent: Intent) -> Result<(), &'static str> {
        self.writes.borrow_mut().push(intent);
        Ok(())
    }
    fn snapshot(&self) -> Arc<State> {
        self.state.borrow().clone()
    }
    fn drain_attention(&self) -> (ui::Connection, Vec<serde_json::Value>) {
        (self.state.borrow().connection.clone(), Vec::new())
    }
    fn shutdown(&self) {}
}

pub fn review_journey() -> Result<(), String> {
    let mut state = Scene::Streaming.state();
    state.chat.requests = Read::Ready(ui::AtRevision {
        revision: 1,
        value: ["first", "second"]
            .into_iter()
            .map(|id| ui::PendingRequest {
                id: id.into(),
                owner_session_id: SESSION_ID.into(),
                title: id.into(),
                details: ui::DisplayValue::Text("Answer".into()),
                kind: ui::RequestKind::Review(ui::ReviewKind::SubagentQuestion),
                created: None,
            })
            .collect(),
    });
    let items = view::visible(&state.chat.requests, Some(1)).unwrap();
    let first = RequestKey::new(1, &items[0]);
    let second = RequestKey::new(1, &items[1]);
    let writes = Rc::new(RefCell::new(Vec::new()));
    let snapshot = Rc::new(RefCell::new(Arc::new(state)));
    let fixture = Rc::new(Fixture {
        state: snapshot.clone(),
        writes: writes.clone(),
    });
    let outcome = Rc::new(RefCell::new(Err("review journey did not run".to_owned())));
    let result = outcome.clone();
    offscreen::run(outcome.clone(), move |cx| {
        cx.set_quit_mode(QuitMode::Explicit);
        let result = result.clone();
        let window = cx
            .open_window(offscreen::options(), move |window, cx| {
                cx.new(|cx| {
                    Root(Some(
                        Desktop::new(fixture, PathBuf::from("/dev/null/layout"), window, cx)
                            .unwrap(),
                    ))
                })
            })
            .unwrap();
        cx.spawn(async move |cx| {
            let outcome = window.update(cx, |root, window, cx| {
                let desktop = root.0.as_mut().unwrap();
                let defer = |enabled| {
                    let mut snapshot = snapshot.borrow_mut();
                    let Read::Ready(context) = &mut Arc::make_mut(&mut snapshot).companion.as_mut().unwrap().context else { unreachable!() };
                    context.policy.as_mut().unwrap().deferred = enabled;
                };
                desktop.collapse_or_dismiss_request(window, cx, true);
                assert_eq!(desktop.collapsed_decision.as_ref(), Some(&first));
                window.focus(&desktop.composer.focus_handle(cx), cx);
                defer(true);
                desktop.refresh(window, cx);
                assert!(desktop.collapsed_decision.is_none() && desktop.request.is_none());
                assert!(desktop.composer.focus_handle(cx).is_focused(window));
                defer(false);
                desktop.refresh(window, cx);
                assert!(desktop.decision_dock_open());
                window.focus(&desktop.composer.focus_handle(cx), cx);
                defer(true);
                desktop.refresh(window, cx);
                assert!(desktop.request.is_none() && desktop.composer.focus_handle(cx).is_focused(window));
                desktop.companion.state.open = true;
                desktop.companion.state.tab = model::Tab::Review;
                desktop.open_inspector_review(first.clone(), window, cx);
                desktop.sync_decision_dock(window, cx);
                assert!(desktop.inspector_review_open() && !desktop.decision_dock_open());
                desktop.collapse_or_dismiss_request(window, cx, true);
                assert!(desktop.collapsed_decision.is_none() && desktop.composer.focus_handle(cx).is_focused(window));
                assert!(!writes.borrow().iter().any(|intent| matches!(intent, Intent::Answer(_))));
                println!("Defer: composer focus retained after collapsed and open dock cleanup and Review Escape; no answers");
                desktop.companion.state.open = false;
                defer(false);
                desktop.refresh(window, cx);
                desktop.open_request(first.clone(), window, cx);
                let _ = desktop.request_panel(window, cx);
                assert!(desktop.inputs["request-field-0"].set_text("retained draft"));
                desktop.open_request(second, window, cx);
                let _ = desktop.request_panel(window, cx);
                desktop.open_request(first.clone(), window, cx);
                let _ = desktop.request_panel(window, cx);
                let draft = desktop.field_text("request-field-0") == "retained draft";
                desktop.open_request(RequestKey { revision: 1, owner_session_id: SESSION_ID.into(), id: "second".into() }, window, cx);
                let saved_requests = snapshot.borrow().chat.requests.clone();
                if let Read::Ready(requests) = &mut Arc::make_mut(&mut snapshot.borrow_mut()).chat.requests { requests.value.retain(|item| item.id != "first"); }
                desktop.refresh(window, cx);
                Arc::make_mut(&mut snapshot.borrow_mut()).chat.requests = saved_requests;
                desktop.refresh(window, cx);
                desktop.open_request(first.clone(), window, cx);
                let _ = desktop.request_panel(window, cx);
                let stale_discarded = desktop.field_text("request-field-0").is_empty();
                assert!(desktop.inputs["request-field-0"].set_text("active draft"));
                let saved_requests = snapshot.borrow().chat.requests.clone();
                if let Read::Ready(requests) = &mut Arc::make_mut(&mut snapshot.borrow_mut()).chat.requests { requests.value.retain(|item| item.id != "first"); }
                desktop.refresh(window, cx);
                Arc::make_mut(&mut snapshot.borrow_mut()).chat.requests = saved_requests;
                desktop.refresh(window, cx);
                desktop.open_request(first.clone(), window, cx);
                let _ = desktop.request_panel(window, cx);
                let active_discarded = desktop.field_text("request-field-0").is_empty();
                assert!(desktop.inputs["request-field-0"].set_text("retained draft"));
                Arc::make_mut(&mut snapshot.borrow_mut()).chat.selected_session = Some("ses_other".into());
                Arc::make_mut(&mut snapshot.borrow_mut()).chat.session.as_mut().unwrap().id = "ses_other".into();
                desktop.refresh(window, cx);
                desktop.open_request(first.clone(), window, cx);
                let _ = desktop.request_panel(window, cx);
                let separate_scope = desktop.field_text("request-field-0").is_empty();
                assert!(desktop.inputs["request-field-0"].set_text("other draft"));
                Arc::make_mut(&mut snapshot.borrow_mut()).chat.selected_session = Some(SESSION_ID.into());
                Arc::make_mut(&mut snapshot.borrow_mut()).chat.session.as_mut().unwrap().id = SESSION_ID.into();
                desktop.refresh(window, cx);
                desktop.open_request(first.clone(), window, cx);
                let _ = desktop.request_panel(window, cx);
                let original_scope = desktop.field_text("request-field-0").is_empty();
                assert!(desktop.inputs["request-field-0"].set_text("retained draft"));
                let original_location = snapshot.borrow().chat.session.as_ref().unwrap().directory.clone();
                Arc::make_mut(&mut snapshot.borrow_mut()).chat.session.as_mut().unwrap().directory = Some("/synthetic/other".into());
                desktop.refresh(window, cx);
                Arc::make_mut(&mut snapshot.borrow_mut()).chat.session.as_mut().unwrap().directory = original_location;
                desktop.refresh(window, cx);
                desktop.open_request(first.clone(), window, cx);
                let _ = desktop.request_panel(window, cx);
                let location_discarded = desktop.field_text("request-field-0").is_empty();
                assert!(desktop.inputs["request-field-0"].set_text("retained draft"));
                defer(true);
                desktop.refresh(window, cx);
                desktop.companion.state.open = true;
                desktop.companion.state.tab = model::Tab::Review;
                desktop.open_inspector_review(first.clone(), window, cx);
                desktop.sync_decision_dock(window, cx);
                assert_eq!(desktop.field_text("request-field-0"), "retained draft");
                let decision = ui::Decision::Review(ui::ReviewDecision::DismissSubagentQuestion);
                desktop.answer(first.clone(), decision.clone(), window, cx);
                let editor = desktop.request.is_some();
                desktop.answer(first, decision, window, cx);
                desktop.companion.state.open = false;
                defer(false);
                desktop.refresh(window, cx);
                let once = writes.borrow().iter().filter(|intent| matches!(intent, Intent::Answer(_))).count() == 1;
                desktop.open_request(RequestKey { revision: 1, owner_session_id: SESSION_ID.into(), id: "second".into() }, window, cx);
                let second = desktop.request.as_ref().unwrap().key.clone();
                desktop.answer(second.clone(), ui::Decision::Review(ui::ReviewDecision::DismissSubagentQuestion), window, cx);
                let blocked = writes.borrow().iter().filter(|intent| matches!(intent, Intent::Answer(_))).count() == 1;
                Arc::make_mut(&mut snapshot.borrow_mut()).review_answer_result = Some(ui::ChildAnswerResult { attempt: 1, revision: 1, selected_session_id: SESSION_ID.into(), owner_session_id: SESSION_ID.into(), request_id: "first".into(), outcome: Err(workspace::WorkspaceError::NotSent("synthetic failure")) });
                desktop.refresh(window, cx);
                desktop.open_request(RequestKey { revision: 1, owner_session_id: SESSION_ID.into(), id: "first".into() }, window, cx);
                let failure = desktop.request.as_ref().and_then(|editor| editor.review_status.as_deref()) == Some("Not sent: synthetic failure");
                let retained = desktop.field_text("request-field-0") == "retained draft";
                let first = desktop.request.as_ref().unwrap().key.clone();
                desktop.answer(first, ui::Decision::Review(ui::ReviewDecision::DismissSubagentQuestion), window, cx);
                let explicit_retry = writes.borrow().iter().filter(|intent| matches!(intent, Intent::Answer(_))).count() == 2;
                Arc::make_mut(&mut snapshot.borrow_mut()).review_answer_result = Some(ui::ChildAnswerResult { attempt: 2, revision: 1, selected_session_id: SESSION_ID.into(), owner_session_id: SESSION_ID.into(), request_id: "first".into(), outcome: Ok(()) });
                desktop.refresh(window, cx);
                desktop.open_request(second.clone(), window, cx);
                desktop.answer(second.clone(), ui::Decision::Review(ui::ReviewDecision::DismissSubagentQuestion), window, cx);
                Arc::make_mut(&mut snapshot.borrow_mut()).chat.selected_session = Some("ses_other".into());
                Arc::make_mut(&mut snapshot.borrow_mut()).chat.session.as_mut().unwrap().id = "ses_other".into();
                desktop.refresh(window, cx);
                Arc::make_mut(&mut snapshot.borrow_mut()).chat.selected_session = Some(SESSION_ID.into());
                Arc::make_mut(&mut snapshot.borrow_mut()).chat.session.as_mut().unwrap().id = SESSION_ID.into();
                desktop.refresh(window, cx);
                desktop.open_request(second.clone(), window, cx);
                desktop.answer(second.clone(), ui::Decision::Review(ui::ReviewDecision::DismissSubagentQuestion), window, cx);
                let navigation_gate = writes.borrow().iter().filter(|intent| matches!(intent, Intent::Answer(_))).count() == 3;
                Arc::make_mut(&mut snapshot.borrow_mut()).review_answer_result = Some(ui::ChildAnswerResult { attempt: 3, revision: 1, selected_session_id: SESSION_ID.into(), owner_session_id: SESSION_ID.into(), request_id: "second".into(), outcome: Err(workspace::WorkspaceError::NotConfirmed("synthetic uncertainty")) });
                desktop.refresh(window, cx);
                let uncertain = desktop.request.as_ref().and_then(|editor| editor.review_status.as_deref()) == Some("Not confirmed: synthetic uncertainty Refresh before deciding what to do next.");
                desktop.answer(second.clone(), ui::Decision::Review(ui::ReviewDecision::DismissSubagentQuestion), window, cx);
                Arc::make_mut(&mut snapshot.borrow_mut()).chat.selected_session = Some("ses_other".into());
                Arc::make_mut(&mut snapshot.borrow_mut()).chat.session.as_mut().unwrap().id = "ses_other".into();
                desktop.refresh(window, cx);
                Arc::make_mut(&mut snapshot.borrow_mut()).chat.selected_session = Some(SESSION_ID.into());
                Arc::make_mut(&mut snapshot.borrow_mut()).chat.session.as_mut().unwrap().id = SESSION_ID.into();
                desktop.refresh(window, cx);
                desktop.open_request(second.clone(), window, cx);
                desktop.answer(second, ui::Decision::Review(ui::ReviewDecision::DismissSubagentQuestion), window, cx);
                let no_retry = writes.borrow().iter().filter(|intent| matches!(intent, Intent::Answer(_))).count() == 3;
                if !draft || !stale_discarded || !active_discarded || !separate_scope || !original_scope || !location_discarded || !editor || !once || !blocked || !failure || !retained || !explicit_retry || !navigation_gate || !uncertain || !no_retry { return Err(format!("review assertions: draft={draft}, stale_discarded={stale_discarded}, active_discarded={active_discarded}, separate_scope={separate_scope}, original_scope={original_scope}, location_discarded={location_discarded}, editor={editor}, single_write={once}, blocked={blocked}, failure={failure}, retained={retained}, explicit_retry={explicit_retry}, navigation_gate={navigation_gate}, uncertain={uncertain}, no_retry={no_retry}")); }
                Ok(())
            }).unwrap();
            if let Err(error) = &outcome {
                eprintln!("{error}");
                std::process::exit(1);
            }
            println!("review journey passed");
            *result.borrow_mut() = outcome;
            cx.update(|cx| cx.quit());
        }).detach();
    });
    outcome.replace(Ok(()))
}
