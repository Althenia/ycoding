use super::{
    Core, Environment, Exchange, Finding, JsonValue, MeetingDatabase, ObjectEncoder, TIMEZONE, ask,
    completed_tool, discovery, exec, field, fs, list, location_scope, named_call, now, parse_json,
    query, refuse, result, session, session_ids, session_message, string, stringify_json, support,
    text, units, uuid, v5,
};
use std::{net::SocketAddr, path::Path, sync::Arc, time::Duration};
use ycoding_core::{
    session::analysis::{Analysis, Generator},
    ycoding_store::meeting,
};

const MEETING: &str = "review-timezones";
const MOMENT: &str = "zone-policy";
const TARGET: &str = "timezone.txt#L1-L1";
const QUOTE: &str = "Reject invalid zones";
const CORRECTION: &str = "Flag invalid zones for review instead";
const REVISED: Finding = Finding {
    key: "review-zone",
    file: TIMEZONE.file,
    before: TIMEZONE.after,
    after: "invalid=pending",
    command: "grep -Fxq invalid=review timezone.txt",
    exit: 1,
};

struct Review<'a> {
    wire: support::Client,
    env: &'a Arc<Environment>,
    core: &'a Core,
    path: &'a str,
    requests: &'a async_channel::Receiver<Exchange>,
}

impl Review<'_> {
    async fn seed(&mut self) -> (v5::LosslessString, session::Id) {
        let owner: v5::SessionCreateResult = ask(
            &mut self.wire,
            "session.create",
            location_scope(self.path),
            v5::SessionCreateRequest {
                payload: v5::SessionCreateRequestPayload {
                    title: Some(text("Private project")),
                    ..Default::default()
                },
            },
        )
        .await;
        let id = session::Id::new(units(&owner.data.id)).unwrap();
        let info = self.core.sessions.get_async(&id).await.unwrap().unwrap();
        let private = Generator::new(
            self.core.sessions.clone(),
            self.core.execution.coordinator().clone(),
            Analysis::new(32_000),
            info.location,
            info.project_id,
            None,
        )
        .create_session(None)
        .await
        .unwrap();
        let directory = Path::new(self.path);
        fs::write(
            directory.join(TIMEZONE.file),
            format!("{}\n", TIMEZONE.before),
        )
        .await
        .unwrap();
        let roots = self.core.roots.as_ref().unwrap();
        let data = discovery::directory(directory, Some(&roots.data), &roots.os_home).unwrap();
        let db = exec::spawn_blocking(move || MeetingDatabase::open(&data.join("meetings.redb")))
            .await
            .unwrap()
            .unwrap();
        let record = ObjectEncoder::new()
            .field("id", MEETING)
            .field("title", "Time zone policy")
            .field("sessionID", private.as_str())
            .field("engineeringSessionID", &id)
            .field("importKey", "synthetic-recording")
            .finish();
        db.write(move |tx| {
            let at = now();
            meeting::create_meeting(tx, &record, &at)?;
            let segment = format!(
                r#"{{"id":"{MOMENT}","meetingID":"{MEETING}","sequence":1,"source":"remote","speakerID":"unknown","startMs":200,"endMs":900,"rawText":"{QUOTE}","text":"{QUOTE}","state":"final","model":"synthetic","createdAt":"{at}","sourceID":"recording","evidenceID":"observation","evidenceRevision":1,"revision":1}}"#
            );
            meeting::put_segment(tx, &parse_json(&segment).unwrap())?;
            meeting::update_meeting(
                tx,
                &MEETING.into(),
                &parse_json(r#"{"status":"stopped"}"#).unwrap(),
                &at,
            )?;
            Ok(())
        })
        .await
        .unwrap();
        db.close().await.unwrap();
        (owner.data.id, session::Id::new(private).unwrap())
    }

    async fn read(&mut self) -> v5::MeetingReview {
        ask(
            &mut self.wire,
            "meeting.review",
            location_scope(self.path),
            v5::MeetingReviewRequest {
                query: query(self.path, None),
                meeting_id: Some(text(MEETING)),
                ..Default::default()
            },
        )
        .await
    }

    fn action(&self, action: &str, revision: &v5::LosslessString) -> v5::MeetingReviseRequest {
        v5::MeetingReviseRequest {
            query: query(self.path, None),
            meeting_id: Some(text(MEETING)),
            action: text(action),
            request_id: text(&uuid().unwrap()),
            revision: Some(revision.clone()),
            ..Default::default()
        }
    }

    fn work(&self, action: &str, task: &v5::MeetingConclusion) -> v5::MeetingReviseRequest {
        v5::MeetingReviseRequest {
            finding_id: Some(task.finding.id.clone()),
            ..self.action(action, &task.revision)
        }
    }

    async fn change(&mut self, request: v5::MeetingReviseRequest) -> v5::MeetingChange {
        ask(
            &mut self.wire,
            "meeting.revise",
            location_scope(self.path),
            request,
        )
        .await
    }

    async fn reject_work(&mut self, task: &v5::MeetingConclusion) {
        for action in ["draft", "implement"] {
            let request = self.work(action, task);
            let _: v5::ConflictError = refuse(
                &mut self.wire,
                "meeting.revise",
                location_scope(self.path),
                request,
            )
            .await;
        }
        assert!(self.requests.is_empty());
    }

    async fn reject_implementation(
        &mut self,
        before_draft: &v5::MeetingConclusion,
        current: &v5::MeetingReview,
    ) {
        let request = self.work("implement", before_draft);
        let error: v5::ConflictError = refuse(
            &mut self.wire,
            "meeting.revise",
            location_scope(self.path),
            request,
        )
        .await;
        assert!(!units(&error.message).trim().is_empty());
        assert_eq!(&self.read().await, current);
        assert!(self.requests.is_empty());
    }

    async fn analyze(
        &mut self,
        owner: &v5::LosslessString,
        page: &v5::MeetingReview,
        quote: &str,
        rule: Finding,
    ) -> v5::MeetingReview {
        let request = v5::MeetingReviseRequest {
            session_id: Some(owner.clone()),
            paths: vec![text(TARGET)],
            text: Some(text("What should change?")),
            ..self.action("analyze", &page.cards[0].revision)
        };
        let requests = self.requests;
        let reply = async {
            let (body, answer) = requests.recv().await.unwrap();
            assert!(!stringify_json(&body).contains("\"tools\":"));
            let user = list(field(&body, "messages"))
                .iter()
                .find(|m| string(field(m, "role")) == "user")
                .unwrap();
            let input = parse_json(string(field(user, "content")).lines().last().unwrap()).unwrap();
            let [moment] = list(field(&input, "transcript")) else {
                panic!("expected one finalized moment")
            };
            assert_eq!(string(field(moment, "id")), MOMENT);
            assert_eq!(string(field(moment, "text")), quote);
            let [source] = list(field(&input, "knowledge")) else {
                panic!("expected the inspected project line")
            };
            assert_eq!(string(field(source, "target")), TARGET);
            assert_eq!(string(field(source, "content")), rule.before);
            let source_id = string(field(source, "id"));
            let revision = string(field(source, "revision"));
            assert!(!revision.is_empty());
            let extraction = format!(
                r#"{{"summary":"Review time zones","findings":[{{"kind":"task","summary":"Handle invalid zones","sourceSegmentIds":["{MOMENT}"],"sourceIds":["{source_id}"],"acceptance":"{}","confidence":1}}],"proposals":[]}}"#,
                rule.command
            );
            answer.send(finish(&extraction)).unwrap();
            (text(source_id), text(revision))
        };
        let (done, (source, revision)) = futures_util::join!(self.change(request), reply);
        assert_eq!(done.state, text("reviewed"));
        let reviewed = self.read().await;
        assert_eq!(reviewed.analysis_session, page.analysis_session);
        let [item] = reviewed.conclusions.as_slice() else {
            panic!("reanalysis must update one finding")
        };
        assert_eq!(item.finding.status, text("unconfirmed"));
        assert_eq!(item.finding.segment_ids, [text(MOMENT)]);
        assert_eq!(item.acceptance, Some(text(rule.command)));
        assert!(item.stale_reason.is_none());
        let [citation] = item.citations.as_slice() else {
            panic!("expected one current citation")
        };
        assert_eq!(citation.id, source);
        assert_eq!(citation.path, text(rule.file));
        assert_eq!((citation.first_line, citation.last_line), (1, 1));
        assert_eq!(citation.excerpt, Some(text(rule.before)));
        assert_eq!(citation.revision, revision);
        assert!(self.requests.is_empty());
        reviewed
    }

    async fn implement(
        &mut self,
        task: &v5::MeetingConclusion,
        rule: Finding,
        address: SocketAddr,
    ) -> v5::MeetingReview {
        let mut ids = session_ids(self.env, self.path).await;
        self.change(self.work("confirm", task)).await;
        let confirmed = self.read().await;
        let item = &confirmed.conclusions[0];
        assert_eq!(item.finding.status, text("confirmed"));
        assert_eq!(item.finding.id, task.finding.id);
        no_current_proof(item);
        assert_eq!(confirmed.cards[0].unresolved, 1);
        assert_eq!(session_ids(self.env, self.path).await, ids);
        if let Some(previous) = &task.work_session {
            assert_eq!(item.work_state, Some(text("previous")));
            assert_eq!(item.work_session.as_ref(), Some(previous));
            let old = session::Id::new(units(previous)).unwrap();
            let prior = history(self.core, &old).await;
            self.reject_implementation(item, &confirmed).await;
            assert_eq!(session_ids(self.env, self.path).await, ids);
            assert_eq!(history(self.core, &old).await, prior);
        }
        let before_draft = item;
        let request = self.work("draft", before_draft);
        let draft = self.change(request.clone()).await;
        assert_eq!(draft.state, text("draft"));
        assert!(ids.insert(units(draft.session_id.as_ref().unwrap())));
        let drafted = self.read().await;
        let item = &drafted.conclusions[0];
        assert_eq!(drafted.cards[0].unresolved, 0);
        assert_ne!(item.revision, before_draft.revision);
        assert_ne!(item.work_session, before_draft.work_session);
        assert_eq!(item.work_session, draft.session_id);
        assert_eq!(item.work_state, Some(text("draft")));
        no_current_proof(item);
        let id = session::Id::new(units(item.work_session.as_ref().unwrap())).unwrap();
        for retry in [
            request,
            self.work("draft", before_draft),
            self.work("draft", item),
        ] {
            assert_eq!(self.change(retry).await, draft);
            assert_eq!(self.read().await, drafted);
        }
        if before_draft.work_session.is_some() {
            self.reject_implementation(before_draft, &drafted).await;
        }
        assert_eq!(session_ids(self.env, self.path).await, ids);
        assert!(history(self.core, &id).await.is_empty());
        assert!(!self.core.execution.is_active(&id) && self.requests.is_empty());
        let request = self.work("implement", item);
        let pending = self.change(request.clone()).await;
        assert_eq!(pending.session_id, draft.session_id);
        assert_eq!(pending.state, text("pending"));
        let (opening, edit) = exec::timeout(Duration::from_secs(15), self.requests.recv())
            .await
            .expect("implementation returned pending without a new work request")
            .unwrap();
        let input = list(field(&opening, "messages"))
            .iter()
            .filter(|m| string(field(m, "role")) == "user")
            .map(|m| stringify_json(field(m, "content")))
            .find(|prompt| prompt.contains(rule.command))
            .expect("active acceptance criteria missing in work request");
        assert_scope(&input, item, rule);
        let edit_id = format!("edit_{}", rule.key);
        let shell_id = format!("check_{}", rule.key);
        edit.send(named_call(
            &edit_id,
            "edit",
            ObjectEncoder::new()
                .field("path", rule.file)
                .field("oldString", rule.before)
                .field("newString", rule.after)
                .finish(),
        ))
        .unwrap();
        let (edited, check) = self.requests.recv().await.unwrap();
        assert!(result(&edited, &edit_id).contains("Edited file successfully"));
        let current = fs::read_to_string(Path::new(self.path).join(rule.file))
            .await
            .unwrap();
        assert_eq!(current, format!("{}\n", rule.after));
        check
            .send(named_call(
                &shell_id,
                "shell",
                ObjectEncoder::new().field("command", rule.command).finish(),
            ))
            .unwrap();
        let (checked, response) = self.requests.recv().await.unwrap();
        assert!(
            result(&checked, &shell_id)
                .contains(&format!("Command exited with code {}.", rule.exit))
        );
        response.send(finish("See the recorded check.")).unwrap();
        self.core.execution.await_idle(&id).await;
        let saved = self.read().await;
        let proof = &saved.conclusions[0];
        assert_eq!(proof.work_session, pending.session_id);
        assert_eq!(proof.finding.id, task.finding.id);
        assert_eq!(proof.citations, task.citations);
        assert_eq!(proof.acceptance, task.acceptance);
        assert_eq!(proof.work_state, Some(text("completed")));
        let diff = units(proof.diff.as_ref().unwrap());
        assert!(diff.contains(rule.file));
        assert!(diff.contains(&format!("-{}\n+{}", rule.before, rule.after)));
        let verification = units(proof.verification.as_ref().unwrap());
        assert_eq!(verification.matches("Shell exit ").count(), 1);
        assert!(verification.contains(&format!("Shell exit {}", rule.exit)));
        if rule.exit != 0 {
            assert!(!diff.contains(TIMEZONE.before));
            assert!(!verification.contains("Shell exit 0"));
            assert!(!verification.to_ascii_lowercase().contains("passed"));
        }
        let previous = self.wire.epoch.clone();
        self.wire = support::Client::open(address, &[]).await.unwrap();
        assert_ne!(self.wire.epoch, previous);
        assert_eq!(self.read().await, saved);
        let retry = self.work("implement", proof);
        for replay in [request, retry] {
            assert_eq!(self.change(replay).await, pending);
            self.core.execution.await_idle(&id).await;
            assert_eq!(self.read().await, saved);
            assert!(self.requests.is_empty());
        }
        saved
    }
}

fn finish(content: &str) -> String {
    let value = stringify_json(&JsonValue::String(content.into()));
    format!(
        r#"{{"id":"finish","choices":[{{"index":0,"delta":{{"content":{value}}},"finish_reason":"stop"}}]}}"#
    )
}

fn assert_scope(prompt: &str, item: &v5::MeetingConclusion, rule: Finding) {
    for term in [
        MEETING,
        MOMENT,
        TARGET,
        rule.command,
        &units(&item.finding.id),
        &units(&item.citations[0].revision),
    ] {
        assert!(prompt.contains(term), "missing reviewed scope or citation");
    }
    if rule.exit != 0 {
        assert!(!prompt.contains(TIMEZONE.command));
    }
}

fn no_current_proof(item: &v5::MeetingConclusion) {
    assert!(
        item.diff.is_none(),
        "old patch reported for revised evidence"
    );
    assert!(
        item.verification.is_none(),
        "old shell exit reported for revised evidence"
    );
    assert_ne!(item.work_state, Some(text("completed")));
}

async fn history(core: &Core, id: &session::Id) -> Vec<session_message::Info> {
    assert!(core.sessions.get_async(id).await.unwrap().is_some());
    assert!(!core.execution.is_active(id));
    let sessions = core.sessions.clone();
    let id = id.clone();
    exec::spawn_read_blocking(move || {
        assert!(sessions.pending_list(&id).unwrap().is_empty());
        let messages = sessions.recent(&id, 32).unwrap();
        let users = messages
            .iter()
            .filter_map(|m| match m {
                session_message::Info::User(user) => Some(user),
                _ => None,
            })
            .collect::<Vec<_>>();
        let admitted = sessions
            .log_selected(&id, &["session.input.admitted.1"], None, 16)
            .unwrap();
        assert!(admitted.next.is_none());
        assert_eq!(admitted.events.len(), users.len());
        for (event, user) in admitted.events.iter().zip(users) {
            assert!(user.time.consumed.is_some());
            assert_eq!(
                event.event.0.data.0.get(&"inputID".into()),
                Some(&JsonValue::String(user.id.as_lossless().clone()))
            );
        }
        messages
            .into_iter()
            .filter(|m| {
                matches!(
                    m,
                    session_message::Info::User(_) | session_message::Info::Assistant(_)
                )
            })
            .collect()
    })
    .await
    .unwrap()
}

fn check_run(
    messages: &[session_message::Info],
    item: &v5::MeetingConclusion,
    rule: Finding,
) -> session_message::Id {
    use session_message::Info::{Assistant, User};
    let [
        User(user),
        Assistant(edit),
        Assistant(shell),
        Assistant(last),
    ] = messages
    else {
        panic!("expected one deliberate input, one edit, one check and one final reply")
    };
    assert_scope(user.text.as_str().unwrap(), item, rule);
    let files = completed_tool(edit, "edit")
        .structured
        .get(&"files".into())
        .unwrap();
    let [file] = list(files) else {
        panic!("expected exactly one edit")
    };
    assert_eq!(string(field(file, "file")), rule.file);
    assert!(units(item.diff.as_ref().unwrap()).contains(string(field(file, "patch"))));
    let shell = completed_tool(shell, "shell");
    assert_eq!(
        string(shell.input.get(&"command".into()).unwrap()),
        rule.command
    );
    assert_eq!(
        shell.structured.get(&"exit".into()),
        Some(&JsonValue::Number(f64::from(rule.exit)))
    );
    assert!(last.error.is_none() && last.time.completed.is_some());
    user.id.clone()
}

pub(super) async fn exercise(
    env: &Arc<Environment>,
    root: &Path,
    address: SocketAddr,
    requests: &async_channel::Receiver<Exchange>,
) {
    let core = env.services.core.as_ref().unwrap();
    let directory = root.join("project");
    let path = directory.to_str().unwrap();
    let mut view = Review {
        wire: support::Client::open(address, &[]).await.unwrap(),
        env,
        core,
        path,
        requests,
    };
    let (owner, analysis) = view.seed().await;
    let empty = view.read().await;
    assert!(empty.conclusions.is_empty() && requests.is_empty());
    assert_eq!(
        units(empty.analysis_session.as_ref().unwrap()),
        analysis.as_lossless().to_utf8().unwrap()
    );
    assert_eq!(empty.cards[0].meeting.session_id.as_ref(), Some(&owner));
    let mut ids = session_ids(env, path).await;
    assert_eq!(ids.len(), 2);
    assert!(ids.contains(&units(&owner)));
    assert!(ids.contains(analysis.as_lossless().as_str().unwrap()));
    let first = view.analyze(&owner, &empty, QUOTE, TIMEZONE).await;
    let task = &first.conclusions[0];
    assert!(task.work_session.is_none());
    assert_eq!(session_ids(env, path).await, ids);
    let original = view.implement(task, TIMEZONE, address).await;
    let proven = &original.conclusions[0];
    let old = session::Id::new(units(proven.work_session.as_ref().unwrap())).unwrap();
    let prior = history(core, &old).await;
    let first_input = check_run(&prior, proven, TIMEZONE);
    assert!(ids.insert(units(proven.work_session.as_ref().unwrap())));
    assert_eq!(session_ids(env, path).await, ids);

    view.change(v5::MeetingReviseRequest {
        segment_id: Some(text(MOMENT)),
        text: Some(text(CORRECTION)),
        ..view.action("correct", &text("1"))
    })
    .await;
    let corrected = view.read().await;
    let stale = &corrected.conclusions[0];
    assert_eq!(stale.finding.id, task.finding.id);
    assert_eq!(stale.finding.status, text("unconfirmed"));
    assert!(stale.stale_reason.is_some());
    assert_eq!(stale.work_session, proven.work_session);
    assert_eq!(stale.work_state, Some(text("previous")));
    no_current_proof(stale);
    assert_eq!(corrected.moments[0].revision, 2);
    assert_eq!(corrected.moments[0].raw_text, Some(text(QUOTE)));
    assert_eq!(corrected.moments[0].segment.text, text(CORRECTION));
    view.reject_work(proven).await;
    view.reject_work(stale).await;
    assert_eq!(history(core, &old).await, prior);
    assert_eq!(session_ids(env, path).await, ids);

    let revised = view.analyze(&owner, &corrected, CORRECTION, REVISED).await;
    let task = &revised.conclusions[0];
    assert_eq!(task.finding.id, proven.finding.id);
    assert_ne!(task.revision, proven.revision);
    assert_ne!(task.citations[0].revision, proven.citations[0].revision);
    assert_ne!(task.acceptance, proven.acceptance);
    assert_eq!(task.work_session, proven.work_session);
    assert_eq!(task.work_state, Some(text("previous")));
    view.reject_work(task).await;
    assert_eq!(session_ids(env, path).await, ids);
    assert_eq!(history(core, &old).await, prior);
    no_current_proof(task);

    let done = view.implement(task, REVISED, address).await;
    let current = &done.conclusions[0];
    let work = units(current.work_session.as_ref().unwrap());
    assert!(ids.insert(work.clone()));
    let new = session::Id::new(work).unwrap();
    assert_ne!(new, old);
    let latest = history(core, &new).await;
    let retained = history(core, &old).await;
    assert!(retained.starts_with(&prior));
    assert_eq!(retained, prior);
    let new_run = &latest[..];
    assert_ne!(check_run(new_run, current, REVISED), first_input);
    assert_eq!(session_ids(env, path).await, ids);
    view.reject_work(proven).await;
    assert_eq!(view.read().await, done);
    assert_eq!(history(core, &new).await, latest);
    view.change(v5::MeetingReviseRequest {
        confirmed: Some(true),
        ..view.action("delete", &done.cards[0].revision)
    })
    .await;
    assert!(core.sessions.get_async(&analysis).await.unwrap().is_none());
    assert!(ids.remove(analysis.as_lossless().as_str().unwrap()));
    assert_eq!(session_ids(env, path).await, ids);
    assert_eq!(history(core, &old).await, retained);
    assert_eq!(history(core, &new).await, latest);
    assert_eq!(
        fs::read_to_string(directory.join(REVISED.file))
            .await
            .unwrap(),
        format!("{}\n", REVISED.after)
    );
    assert!(requests.is_empty());
}
