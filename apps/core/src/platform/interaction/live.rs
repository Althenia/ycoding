use super::{
    Authority, Value,
    planner::{
        Frame, Observation, Planner, Step,
        talker::{Event, Signal, talk},
    },
};
use futures_util::future::{Either, select};
use serde_json::json;
use std::{
    collections::HashMap,
    pin::pin,
    sync::{Arc, Weak},
};

pub(super) fn start(
    authority: &Arc<Authority>,
    session: &str,
    generation: &str,
    platform: &'static str,
    planner: Arc<Planner>,
    read_only: bool,
) -> async_channel::Sender<Signal> {
    let (sender, inbox) = async_channel::bounded(super::MAX_SIGNALS + 1);
    let pilot = Pilot {
        authority: Arc::downgrade(authority),
        session: session.to_owned(),
        generation: generation.to_owned(),
        platform,
        commands: HashMap::new(),
        observed_at: 0,
        frame: None,
    };
    crate::exec::spawn_local(pilot.fly(planner, read_only, inbox)).detach();
    sender
}

struct Pilot {
    authority: Weak<Authority>,
    session: String,
    generation: String,
    platform: &'static str,
    commands: HashMap<u64, (String, u64, Option<u64>)>,
    observed_at: u64,
    frame: Option<(u64, u64, u64)>,
}

impl Pilot {
    async fn fly(
        mut self,
        planner: Arc<Planner>,
        read_only: bool,
        inbox: async_channel::Receiver<Signal>,
    ) {
        let (signals, talker_inbox) = async_channel::bounded(32);
        let (outbox, events) = async_channel::bounded(64);
        let pump = async move {
            if read_only {
                self.observe(&signals).await;
            }
            loop {
                match select(pin!(inbox.recv()), pin!(events.recv())).await {
                    Either::Left((Ok(signal), _)) => {
                        if matches!(signal, Signal::Pause { .. } | Signal::Resume { .. }) {
                            self.frame = None;
                            self.commands.clear();
                        }
                        let fresh =
                            matches!(signal, Signal::Resume { .. } | Signal::Instruction { .. });
                        let _ = signals.send(signal).await;
                        if fresh {
                            self.observe(&signals).await;
                        }
                    }
                    Either::Left((Err(_), _)) => {
                        let _ = signals.send(Signal::Stop).await;
                        return;
                    }
                    Either::Right((Ok(event), _)) => self.handle(event, &signals).await,
                    Either::Right((Err(_), _)) => return,
                }
            }
        };
        futures_util::join!(talk(planner, read_only, talker_inbox, outbox), pump);
    }

    async fn observe(&mut self, signals: &async_channel::Sender<Signal>) {
        let Some(authority) = self.authority.upgrade() else {
            return;
        };
        let after = self.frame.map(|(sequence, ..)| sequence);
        let mut seen = None;
        if let Some(frame) = authority
            .frame(&self.session, &self.generation, after)
            .await
        {
            let number = |key: &str| frame[key].as_u64().unwrap_or_default();
            let (sequence, captured_ms) = (number("sequence"), number("capturedAtMs"));
            self.frame = Some((sequence, captured_ms, number("capturedAt")));
            let id = format!("frame-{sequence}");
            seen = Some(id.clone());
            let _ = signals
                .send(Signal::Frame(Frame {
                    id,
                    mime_type: "image/jpeg".into(),
                    base64: frame["jpeg"].as_str().unwrap_or_default().into(),
                    width: u32::try_from(number("width")).unwrap_or_default(),
                    height: u32::try_from(number("height")).unwrap_or_default(),
                    captured_ms,
                }))
                .await;
        }
        let Ok(value) = authority.observe(&self.session, &self.generation).await else {
            return;
        };
        self.observed_at = super::now();
        if let Some(postcondition) = value["postcondition"].as_str() {
            let _ = signals
                .send(Signal::Outcome(format!("observed result {postcondition}")))
                .await;
        }
        if let Ok(mut observation) = Observation::from_value(self.platform, &value) {
            if observation.frame.is_none() {
                observation.frame = seen;
            }
            let _ = signals.send(Signal::Observation(observation)).await;
        }
    }

    async fn command(&self, update: Value) -> Value {
        match self.authority.upgrade() {
            Some(authority) => {
                authority
                    .command(&self.session, &self.generation, update)
                    .await
            }
            None => Value::Null,
        }
    }

    fn guide(&self, intent: u64, text: &str, failed: bool) {
        if let Some(authority) = self.authority.upgrade() {
            authority.guide(&self.session, &self.generation, intent, text, failed);
        }
    }

    async fn handle(&mut self, event: Event, signals: &async_channel::Sender<Signal>) {
        match event {
            Event::Begin {
                proposal,
                intent,
                revision,
                captured_ms,
            } => {
                let Ok(id) = super::validation::uuid() else {
                    return;
                };
                let captured = captured_ms.unwrap_or(self.observed_at);
                let frame_at = self
                    .frame
                    .filter(|(_, ms, _)| Some(*ms) == captured_ms)
                    .map(|(.., nanos)| nanos);
                self.commands
                    .insert(proposal, (id.clone(), captured, frame_at));
                let mut update = json!({"op":"begin","commandID":id,"intent":intent,"capturedAt":captured,"revision":revision});
                if let Some(frame_at) = frame_at {
                    update["frameCapturedAt"] = json!(frame_at);
                }
                self.command(update).await;
            }
            Event::Delta { .. } => {}
            Event::Cancelled { proposal, reason } => {
                if let Some((id, captured, _)) = self.commands.remove(&proposal) {
                    self.command(
                        json!({"op":"cancelled","commandID":id,"intent":0,"capturedAt":captured}),
                    )
                    .await;
                }
                if reason == "planner_offline"
                    && let Some(authority) = self.authority.upgrade()
                {
                    authority.pause(&self.session, &self.generation, &reason);
                }
            }
            Event::Ready {
                proposal,
                intent,
                plan,
                ..
            } => {
                let Some((id, captured, _)) = self.commands.remove(&proposal) else {
                    return;
                };
                let overlay = plan.overlay();
                let expectation = plan.expectation();
                let action = match plan.step {
                    Step::Act { action, .. } => action,
                    step => {
                        self.command(json!({"op":"cancelled","commandID":id,"intent":intent,"capturedAt":captured}))
                            .await;
                        let outcome = match (step, overlay, self.authority.upgrade()) {
                            (Step::Guidance { text }, ..) => {
                                self.guide(intent, &text, false);
                                "guidance shown"
                            }
                            (Step::Highlight { label, .. }, Some(overlay), Some(authority)) => {
                                let shown = authority
                                    .highlight(
                                        &self.session,
                                        &self.generation,
                                        plan.revision,
                                        overlay,
                                    )
                                    .await;
                                if shown["outcome"] == "shown" {
                                    "highlight shown"
                                } else {
                                    self.guide(intent, &label, true);
                                    "highlight failed; guidance shown"
                                }
                            }
                            (Step::Highlight { label, .. }, ..) => {
                                self.guide(intent, &label, true);
                                "highlight failed; guidance shown"
                            }
                            (Step::Act { .. }, ..) => return,
                        };
                        let _ = signals.send(Signal::Outcome(outcome.to_owned())).await;
                        return;
                    }
                };
                let mut update = json!({"op":"ready","commandID":id,"intent":intent,"capturedAt":captured,"revision":plan.revision,"action":action});
                if let Some(expect) = expectation {
                    update["expect"] = expect;
                }
                let result = self.command(update).await;
                let outcome = match result["outcome"].as_str() {
                    Some("executed") => result["result"]["outcome"].as_str().unwrap_or("unknown"),
                    Some(outcome) => outcome,
                    None => "unknown",
                };
                let _ = signals.send(Signal::Outcome(outcome.to_owned())).await;
                self.observe(signals).await;
            }
        }
    }
}
