use std::collections::VecDeque;

use serde_json::Value;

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
            "session.execution.succeeded" => "session.execution.succeeded",
            "session.execution.failed" => "session.execution.failed",
            _ => return None,
        };
        let data = event
            .get("data")
            .or_else(|| event.get("properties"))
            .or_else(|| event.get("payload"))
            .unwrap_or(event);
        let session = data.get("sessionID").and_then(Value::as_str).unwrap_or("");
        let is_request = !matches!(
            canonical,
            "session.execution.succeeded" | "session.execution.failed"
        );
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
            Some("session.execution.succeeded") => "session.execution.succeeded",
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
        "INDEX_NOTICE_SESSION_STATE" => match event_type {
            Some("session.execution.succeeded") => "session.execution.succeeded",
            Some("session.execution.failed") => "session.execution.failed",
            _ => match event.get("state").and_then(Value::as_str) {
                Some("INDEX_SESSION_STATE_COMPLETED") => "session.execution.succeeded",
                Some("INDEX_SESSION_STATE_FAILED") => "session.execution.failed",
                _ => return None,
            },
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

pub fn is_attention(value: &Value) -> bool {
    attention_parts(value).is_some()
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
            "session.execution.succeeded" => (Kind::Complete, Sound::Complete),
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
        if !settings.enabled {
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
            &json!({"type":"session.execution.succeeded","id":"event-3"}),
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

    #[test]
    fn attention_maps_all_events_and_honors_effect_switches() {
        let mut attention = Attention::default();
        let settings = crate::preferences::Attention {
            enabled: true,
            notifications: false,
            sound: true,
            volume: 0.5,
        };
        for (name, sound) in [
            ("permission.asked", Sound::Permission),
            ("guardrail.asked", Sound::Permission),
            ("question.asked", Sound::Question),
            ("form.created", Sound::Question),
            ("session.execution.succeeded", Sound::Complete),
            ("session.execution.failed", Sound::Failure),
        ] {
            let mut effects = Vec::new();
            attention.event(&json!({"type":name,"id":name}), settings, false, |effect| {
                effects.push(effect)
            });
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
    fn index_notices_map_to_attention_and_deduplicate_with_public_events() {
        let mut attention = Attention::default();
        let settings = crate::preferences::Attention {
            enabled: true,
            notifications: true,
            sound: true,
            volume: 0.5,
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
