use std::collections::{BTreeMap, BTreeSet, VecDeque};

use serde_json::{Value, json};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Request,
    Complete,
    Failure,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sound {
    Permission,
    Question,
    Complete,
    Failure,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Effect {
    Notify(Kind),
    Play(Sound, f64),
    Stop,
}

#[derive(Default)]
pub struct NotificationAuthorization {
    requested: bool,
    allowed: Option<bool>,
    failed: bool,
}

impl NotificationAuthorization {
    pub fn begin(&mut self) -> bool {
        if self.requested {
            return false;
        }
        self.requested = true;
        true
    }

    pub fn resolve(&mut self, allowed: bool) {
        self.allowed = Some(allowed);
    }

    pub fn allowed(&self) -> Option<bool> {
        self.allowed
    }

    pub fn fail(&mut self) {
        self.allowed = Some(false);
        self.failed = true;
    }

    pub fn notice(&self) -> Option<&'static str> {
        if self.failed {
            return Some("Notification access could not be checked.");
        }
        (self.allowed == Some(false)).then_some(
            "Notifications are denied. Allow notifications for YCoding in System Settings.",
        )
    }
}

#[derive(Default)]
pub struct Attention {
    delivered: VecDeque<String>,
}

fn attention_parts(value: &Value) -> Option<(&'static str, &str, String)> {
    let event = value
        .get("event")
        .filter(|event| event.is_object())
        .unwrap_or(value);
    if let Some(name) = event
        .get("type")
        .or_else(|| event.get("typeName"))
        .and_then(Value::as_str)
    {
        let canonical = match name {
            "permission.asked" => "permission.asked",
            "guardrail.asked" => "guardrail.asked",
            "question.asked" => "question.asked",
            "form.created" => "form.created",
            "session.execution.failed" => "session.execution.failed",
            _ => return None,
        };
        let data = event
            .get("data")
            .or_else(|| event.get("properties"))
            .or_else(|| event.get("payload"))
            .unwrap_or(event);
        let session = data.get("sessionID").and_then(Value::as_str).unwrap_or("");
        let is_request = canonical != "session.execution.failed";
        let id = if is_request {
            data.get("requestID")
                .or_else(|| data.get("id"))
                .or_else(|| data.get("form").and_then(|form| form.get("id")))
                .and_then(Value::as_str)
        } else {
            None
        }
        .or_else(|| event.get("id").and_then(Value::as_str))
        .unwrap_or("");
        return Some((canonical, session, id.to_owned()));
    }
    let kind = event.get("kind").and_then(Value::as_str)?;
    let event_type = event.get("event_type").and_then(Value::as_str);
    let canonical = match kind {
        "INDEX_NOTICE_ATTENTION" => match event_type {
            Some("permission.asked") => "permission.asked",
            Some("guardrail.asked") => "guardrail.asked",
            Some("question.asked") => "question.asked",
            Some("form.created") => "form.created",
            Some("session.execution.failed") => "session.execution.failed",
            _ => match event.get("attention_need").and_then(Value::as_str) {
                Some("PERMISSION" | "REVIEW") => "permission.asked",
                Some("QUESTION") => "question.asked",
                Some("FAILED") => "session.execution.failed",
                _ => return None,
            },
        },
        "INDEX_NOTICE_GLOBAL_FORM" => match event_type {
            Some("form.created") | None => "form.created",
            _ => return None,
        },
        "INDEX_NOTICE_SESSION_STATE" => match event.get("state").and_then(Value::as_str) {
            Some("INDEX_SESSION_STATE_COMPLETED")
                if event
                    .get("parent_id")
                    .and_then(Value::as_str)
                    .is_none_or(str::is_empty) =>
            {
                "session.work.completed"
            }
            Some("INDEX_SESSION_STATE_FAILED") => "session.execution.failed",
            _ if event_type == Some("session.execution.failed") => "session.execution.failed",
            _ => return None,
        },
        _ => return None,
    };
    let session = event
        .get("session_id")
        .and_then(Value::as_str)
        .unwrap_or("");
    let id = event
        .get("request_id")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .or_else(|| {
            event
                .get("durable_seq")
                .and_then(Value::as_u64)
                .map(|seq| seq.to_string())
        })
        .unwrap_or_default();
    Some((canonical, session, id))
}

pub fn session_of(value: &Value) -> Option<&str> {
    attention_parts(value).map(|(_, session, _)| session)
}

pub fn is_attention(value: &Value) -> bool {
    attention_parts(value).is_some()
}

#[derive(Debug, PartialEq, Eq)]
pub enum Notice {
    Ignore,
    Deliver,
    Check { session: String, token: u64 },
}

#[derive(Default)]
pub struct Runs {
    token: u64,
    checks: BTreeMap<String, (u64, u64)>,
    announced: BTreeSet<String>,
}

impl Runs {
    pub fn observe(&mut self, value: &Value) -> Notice {
        let event = value
            .get("event")
            .filter(|event| event.is_object())
            .unwrap_or(value);
        let text = |key: &str| event.get(key).and_then(Value::as_str).unwrap_or("");
        let session = text("session_id");
        if text("kind") == "INDEX_NOTICE_SESSION_STATE"
            && !session.is_empty()
            && text("parent_id").is_empty()
        {
            match text("state") {
                "INDEX_SESSION_STATE_RUNNING" => {
                    self.checks.remove(session);
                    self.announced.remove(session);
                }
                "INDEX_SESSION_STATE_IDLE"
                    if text("event_type").starts_with("session.execution.succeeded")
                        && !self.announced.contains(session) =>
                {
                    self.token += 1;
                    let seq = event
                        .get("durable_seq")
                        .and_then(Value::as_u64)
                        .unwrap_or_default();
                    self.checks.insert(session.to_owned(), (self.token, seq));
                    return Notice::Check {
                        session: session.to_owned(),
                        token: self.token,
                    };
                }
                "INDEX_SESSION_STATE_COMPLETED" => {
                    self.checks.remove(session);
                    if !self.announced.insert(session.to_owned()) {
                        return Notice::Ignore;
                    }
                }
                "INDEX_SESSION_STATE_FAILED" => {
                    self.checks.remove(session);
                }
                _ => {}
            }
        }
        if is_attention(value) {
            Notice::Deliver
        } else {
            Notice::Ignore
        }
    }

    pub fn settle(&mut self, session: &str, token: u64, quiet: bool) -> Option<Value> {
        let (current, seq) = *self.checks.get(session)?;
        if current != token {
            return None;
        }
        self.checks.remove(session);
        if !quiet {
            return None;
        }
        self.announced.insert(session.to_owned());
        Some(json!({
            "kind": "INDEX_NOTICE_SESSION_STATE",
            "session_id": session,
            "state": "INDEX_SESSION_STATE_COMPLETED",
            "durable_seq": seq
        }))
    }
}

pub fn nothing_running(autonomy: &Value, subagents: &Value, shells: &Value) -> bool {
    autonomy["data"].is_object()
        && autonomy["data"]["goal"]["status"] != "active"
        && subagents["data"]["summary"]["active"] == 0
        && !crate::team::running_unlisted(shells)
        && shells["data"]
            .as_array()
            .is_some_and(|shells| shells.iter().all(|shell| shell["status"] != "running"))
}

impl Attention {
    pub fn reset(&mut self, mut effect: impl FnMut(Effect)) {
        self.delivered.clear();
        effect(Effect::Stop);
    }

    pub fn settings_changed(
        settings: crate::preferences::Attention,
        mut effect: impl FnMut(Effect),
    ) {
        if !settings.enabled || !settings.sound {
            effect(Effect::Stop);
        }
    }

    pub fn event(
        &mut self,
        value: &Value,
        settings: crate::preferences::Attention,
        focused: bool,
        mut effect: impl FnMut(Effect),
    ) {
        let Some((name, session, id)) = attention_parts(value) else {
            return;
        };
        let (kind, sound) = match name {
            "permission.asked" | "guardrail.asked" => (Kind::Request, Sound::Permission),
            "question.asked" | "form.created" => (Kind::Request, Sound::Question),
            "session.work.completed" => (Kind::Complete, Sound::Complete),
            "session.execution.failed" => (Kind::Failure, Sound::Failure),
            _ => return,
        };
        let key = format!("{name}:{session}:{id}");
        if self.delivered.contains(&key) {
            return;
        }
        self.delivered.push_back(key);
        if self.delivered.len() > 256 {
            self.delivered.pop_front();
        }
        let wanted = match kind {
            Kind::Request => settings.needs_input,
            Kind::Complete => settings.task_complete,
            Kind::Failure => settings.task_failed,
        };
        if !settings.enabled || !wanted {
            return;
        }
        if settings.notifications && !focused {
            effect(Effect::Notify(kind));
        }
        if settings.sound {
            effect(Effect::Play(sound, settings.volume));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn denied_notification_authorization_shows_a_preference_notice() {
        let mut authorization = NotificationAuthorization::default();
        assert_eq!(authorization.notice(), None);
        assert!(authorization.begin());
        assert!(!authorization.begin());
        authorization.resolve(false);
        assert_eq!(
            authorization.notice(),
            Some("Notifications are denied. Allow notifications for YCoding in System Settings.")
        );
        assert!(!authorization.begin());
    }

    #[test]
    fn notification_authorization_reports_granted_and_failed_results() {
        let mut granted = NotificationAuthorization::default();
        assert!(granted.begin());
        granted.resolve(true);
        assert_eq!(granted.allowed(), Some(true));
        assert_eq!(granted.notice(), None);
        assert!(!granted.begin());

        let mut failed = NotificationAuthorization::default();
        assert!(failed.begin());
        failed.fail();
        assert_eq!(failed.allowed(), Some(false));
        assert_eq!(
            failed.notice(),
            Some("Notification access could not be checked.")
        );
        assert!(!failed.begin());
    }

    #[test]
    fn attention_events_are_scoped_deduplicated_and_private() {
        let mut attention = Attention::default();
        let settings = crate::preferences::Attention {
            enabled: true,
            notifications: true,
            sound: true,
            volume: 0.25,
            ..Default::default()
        };
        let event = json!({"type":"question.asked","id":"event-1","data":{"sessionID":"ses_example","requestID":"req_1","text":"private"}});
        let mut effects = Vec::new();
        attention.event(&event, settings, false, |effect| effects.push(effect));
        attention.event(&event, settings, false, |effect| effects.push(effect));
        assert_eq!(
            effects,
            vec![
                Effect::Notify(Kind::Request),
                Effect::Play(Sound::Question, 0.25)
            ]
        );
        attention.reset(|effect| effects.push(effect));
        assert_eq!(effects.last(), Some(&Effect::Stop));
        effects.clear();
        attention.event(&event, settings, true, |effect| effects.push(effect));
        assert_eq!(effects, vec![Effect::Play(Sound::Question, 0.25)]);
        effects.clear();
        attention.event(&json!({"type":"session.execution.failed","id":"event-2","data":{"error":{"message":"private"}}}), settings, false, |effect| effects.push(effect));
        assert_eq!(
            effects,
            vec![
                Effect::Notify(Kind::Failure),
                Effect::Play(Sound::Failure, 0.25)
            ]
        );
        effects.clear();
        attention.event(
            &named("session.work.completed"),
            crate::preferences::Attention {
                enabled: false,
                ..settings
            },
            false,
            |effect| effects.push(effect),
        );
        assert!(effects.is_empty());
        Attention::settings_changed(
            crate::preferences::Attention {
                enabled: true,
                sound: false,
                ..settings
            },
            |effect| effects.push(effect),
        );
        assert_eq!(effects, vec![Effect::Stop]);
    }

    fn named(name: &str) -> Value {
        if name == "session.work.completed" {
            return json!({
                "kind": "INDEX_NOTICE_SESSION_STATE",
                "session_id": "ses_1",
                "state": "INDEX_SESSION_STATE_COMPLETED",
                "durable_seq": 3
            });
        }
        json!({"type":name,"id":name})
    }

    struct Mac {
        runs: Runs,
        attention: Attention,
        settings: crate::preferences::Attention,
        alerts: usize,
    }

    impl Mac {
        fn new(task_complete: bool) -> Self {
            Self {
                runs: Runs::default(),
                attention: Attention::default(),
                settings: crate::preferences::Attention {
                    enabled: true,
                    notifications: true,
                    sound: true,
                    volume: 0.5,
                    task_complete,
                    ..Default::default()
                },
                alerts: 0,
            }
        }

        fn deliver(&mut self, value: &Value) {
            self.attention.event(value, self.settings, false, |effect| {
                if effect == Effect::Notify(Kind::Complete) {
                    self.alerts += 1;
                }
            });
        }

        fn receive(&mut self, value: Value) -> Option<(String, u64)> {
            match self.runs.observe(&value) {
                Notice::Ignore => None,
                Notice::Deliver => {
                    self.deliver(&value);
                    None
                }
                Notice::Check { session, token } => Some((session, token)),
            }
        }

        fn answer(&mut self, check: Option<(String, u64)>, quiet: bool) {
            if let Some((session, token)) = check
                && let Some(value) = self.runs.settle(&session, token, quiet)
            {
                self.deliver(&value);
            }
        }

        fn run(&mut self, seq: u64, quiet: bool) {
            self.receive(started("ses_1"));
            let check = self.receive(succeeded("ses_1", seq));
            self.answer(check, quiet);
        }
    }

    fn started(session: &str) -> Value {
        json!({"kind":"INDEX_NOTICE_SESSION_STATE","session_id":session,"state":"INDEX_SESSION_STATE_RUNNING","event_type":"session.execution.started.1"})
    }

    fn succeeded(session: &str, seq: u64) -> Value {
        json!({"kind":"INDEX_NOTICE_SESSION_STATE","session_id":session,"state":"INDEX_SESSION_STATE_IDLE","event_type":"session.execution.succeeded.1","durable_seq":seq})
    }

    fn declared(session: &str, seq: u64) -> Value {
        json!({"kind":"INDEX_NOTICE_SESSION_STATE","session_id":session,"state":"INDEX_SESSION_STATE_COMPLETED","event_type":"session.work.completed.1","durable_seq":seq})
    }

    #[test]
    fn an_ordinary_reply_is_announced_once() {
        let mut mac = Mac::new(true);
        mac.run(1, true);
        assert_eq!(mac.alerts, 1);
    }

    #[test]
    fn a_run_that_leaves_work_running_is_announced_only_after_the_last_run() {
        let mut mac = Mac::new(true);
        mac.run(1, false);
        assert_eq!(mac.alerts, 0);
        mac.run(2, true);
        assert_eq!(mac.alerts, 1);
    }

    #[test]
    fn a_reply_and_its_declared_completion_are_announced_once() {
        let mut after = Mac::new(true);
        after.run(1, true);
        after.receive(declared("ses_1", 2));
        assert_eq!(after.alerts, 1);

        let mut before = Mac::new(true);
        before.receive(started("ses_1"));
        let check = before.receive(succeeded("ses_1", 1));
        before.receive(declared("ses_1", 2));
        before.answer(check, true);
        assert_eq!(before.alerts, 1);

        after.run(3, true);
        assert_eq!(after.alerts, 2);
    }

    #[test]
    fn a_child_a_resumed_session_and_a_muted_setting_are_not_announced() {
        let mut mac = Mac::new(true);
        let mut child = succeeded("ses_child", 1);
        child["parent_id"] = json!("ses_1");
        assert_eq!(mac.receive(child), None);
        let mut child = declared("ses_child", 2);
        child["parent_id"] = json!("ses_1");
        mac.receive(child);
        let check = mac.receive(succeeded("ses_1", 3));
        mac.receive(started("ses_1"));
        mac.answer(check, true);
        assert_eq!(mac.alerts, 0);

        let mut muted = Mac::new(false);
        muted.run(1, true);
        assert_eq!(muted.alerts, 0);
    }

    #[test]
    fn work_is_over_only_without_an_active_child_a_running_shell_or_an_active_goal() {
        let idle = json!({"data":{}});
        let done = json!({"data":{"goal":{"status":"completed"}}});
        let goal = json!({"data":{"goal":{"status":"active"}}});
        let children = |active: u64| json!({"data":{"data":[],"summary":{"active":active}}});
        let shells = |status: &str| json!({"data":[{"status":status}]});
        let none = json!({"data":[]});
        assert!(nothing_running(&idle, &children(0), &none));
        assert!(nothing_running(&done, &children(0), &shells("exited")));
        assert!(!nothing_running(&idle, &children(1), &none));
        assert!(!nothing_running(&idle, &children(0), &shells("running")));
        assert!(!nothing_running(&goal, &children(0), &none));
        assert!(!nothing_running(&idle, &json!({"data":{}}), &none));
        let listed = |truncated: bool, running_truncated: bool| json!({"data":[{"status":"exited"}],"truncated":truncated,"running_truncated":running_truncated});
        assert!(nothing_running(&idle, &children(0), &listed(true, false)));
        assert!(!nothing_running(&idle, &children(0), &listed(true, true)));
        assert!(!nothing_running(
            &idle,
            &children(0),
            &json!({"data":[],"truncated":true})
        ));
    }

    #[test]
    fn attention_maps_all_events_and_honors_effect_switches() {
        let mut attention = Attention::default();
        let settings = crate::preferences::Attention {
            enabled: true,
            notifications: false,
            sound: true,
            volume: 0.5,
            ..Default::default()
        };
        for (name, sound) in [
            ("permission.asked", Sound::Permission),
            ("guardrail.asked", Sound::Permission),
            ("question.asked", Sound::Question),
            ("form.created", Sound::Question),
            ("session.work.completed", Sound::Complete),
            ("session.execution.failed", Sound::Failure),
        ] {
            let mut effects = Vec::new();
            attention.event(&named(name), settings, false, |effect| effects.push(effect));
            assert_eq!(effects, vec![Effect::Play(sound, 0.5)]);
        }
        let mut effects = Vec::new();
        attention.event(
            &json!({"type":"permission.asked","id":"new"}),
            crate::preferences::Attention {
                notifications: true,
                sound: false,
                ..settings
            },
            false,
            |effect| effects.push(effect),
        );
        assert_eq!(effects, vec![Effect::Notify(Kind::Request)]);
    }

    #[test]
    fn each_attention_kind_is_delivered_only_while_its_own_setting_is_on() {
        let on = crate::preferences::Attention {
            enabled: true,
            ..Default::default()
        };
        let cases = [
            (
                "question.asked",
                crate::preferences::Attention {
                    needs_input: false,
                    ..on
                },
            ),
            (
                "session.work.completed",
                crate::preferences::Attention {
                    task_complete: false,
                    ..on
                },
            ),
            (
                "session.execution.failed",
                crate::preferences::Attention {
                    task_failed: false,
                    ..on
                },
            ),
        ];
        for (muted, (_, settings)) in cases.iter().enumerate() {
            let mut attention = Attention::default();
            for (index, (name, _)) in cases.iter().enumerate() {
                let mut effects = Vec::new();
                attention.event(&named(name), *settings, false, |effect| {
                    effects.push(effect)
                });
                assert_eq!(
                    effects.is_empty(),
                    index == muted,
                    "{name} with {muted} muted"
                );
            }
        }
    }

    #[test]
    fn index_notices_map_to_attention_and_deduplicate_with_public_events() {
        let mut attention = Attention::default();
        let settings = crate::preferences::Attention {
            enabled: true,
            notifications: true,
            sound: true,
            volume: 0.5,
            ..Default::default()
        };
        let notice = json!({
            "kind": "INDEX_NOTICE_ATTENTION",
            "session_id": "ses_1",
            "event_type": "permission.asked",
            "request_id": "req_1",
            "attention_need": "PERMISSION"
        });
        assert!(is_attention(&notice));
        let mut effects = Vec::new();
        attention.event(&notice, settings, false, |effect| effects.push(effect));
        assert_eq!(
            effects,
            vec![
                Effect::Notify(Kind::Request),
                Effect::Play(Sound::Permission, 0.5)
            ]
        );
        effects.clear();
        let public = json!({
            "type": "permission.asked",
            "id": "evt_1",
            "data": {"sessionID": "ses_1", "requestID": "req_1"}
        });
        attention.event(&public, settings, false, |effect| effects.push(effect));
        assert!(effects.is_empty());

        let completed = json!({
            "kind": "INDEX_NOTICE_SESSION_STATE",
            "session_id": "ses_2",
            "state": "INDEX_SESSION_STATE_COMPLETED",
            "durable_seq": 9
        });
        assert!(is_attention(&completed));
        attention.event(&completed, settings, false, |effect| effects.push(effect));
        assert_eq!(
            effects,
            vec![
                Effect::Notify(Kind::Complete),
                Effect::Play(Sound::Complete, 0.5)
            ]
        );
        assert!(!is_attention(&json!({
            "kind": "INDEX_NOTICE_SESSION_STATE",
            "session_id": "ses_2",
            "state": "INDEX_SESSION_STATE_IDLE"
        })));
    }
}
