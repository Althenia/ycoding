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
    mem,
    pin::pin,
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicU64, Ordering},
    },
};

const MAX_SWITCHES: usize = 3;

#[derive(Default)]
struct Urgent {
    stop: bool,
    stop_action: bool,
    switches: Vec<Signal>,
}

impl Urgent {
    fn switch(&mut self, signal: Signal) {
        let same = |a: &Signal, b: &Signal| {
            matches!(
                (a, b),
                (Signal::Pause { .. }, Signal::Pause { .. })
                    | (Signal::Resume { .. }, Signal::Resume { .. })
            )
        };
        match self.switches.last_mut() {
            Some(last) if same(last, &signal) => *last = signal,
            _ => {
                self.switches.push(signal);
                if self.switches.len() > MAX_SWITCHES {
                    self.switches.drain(..2);
                }
            }
        }
    }

    fn clear(&self) -> bool {
        !self.stop && !self.stop_action && self.switches.is_empty()
    }
}

pub(super) struct Line {
    queue: async_channel::Sender<(u64, Signal)>,
    wake: async_channel::Sender<()>,
    urgent: Arc<Mutex<Urgent>>,
    sent: AtomicU64,
    stopped: Arc<AtomicU64>,
}

impl Line {
    pub(super) fn len(&self) -> usize {
        self.queue.len()
    }

    pub(super) fn try_send(
        &self,
        signal: Signal,
    ) -> Result<(), async_channel::TrySendError<Signal>> {
        let order = self.sent.fetch_add(1, Ordering::SeqCst) + 1;
        let stopping = matches!(signal, Signal::StopAction | Signal::Stop);
        if stopping {
            self.stopped.fetch_max(order, Ordering::SeqCst);
        }
        if !stopping && !matches!(signal, Signal::Pause { .. } | Signal::Resume { .. }) {
            return self
                .queue
                .try_send((order, signal))
                .map_err(|error| match error {
                    async_channel::TrySendError::Full((_, signal)) => {
                        async_channel::TrySendError::Full(signal)
                    }
                    async_channel::TrySendError::Closed((_, signal)) => {
                        async_channel::TrySendError::Closed(signal)
                    }
                });
        }
        {
            let mut urgent = self.urgent.lock().unwrap_or_else(|e| e.into_inner());
            match signal {
                Signal::Stop => urgent.stop = true,
                Signal::StopAction => urgent.stop_action = true,
                signal => urgent.switch(signal),
            }
        }
        let _ = self.wake.try_send(());
        Ok(())
    }
}

pub(super) fn start(
    authority: &Arc<Authority>,
    session: &str,
    generation: &str,
    platform: &'static str,
    planner: Arc<Planner>,
    read_only: bool,
) -> Line {
    let (queue, inbox) = async_channel::bounded(super::MAX_SIGNALS + 1);
    let (wake, woken) = async_channel::bounded(1);
    let line = Line {
        queue,
        wake,
        urgent: Arc::default(),
        sent: AtomicU64::new(0),
        stopped: Arc::default(),
    };
    let pilot = Pilot {
        authority: Arc::downgrade(authority),
        session: session.to_owned(),
        generation: generation.to_owned(),
        platform,
        commands: HashMap::new(),
        observed_at: 0,
        frame: None,
        epoch: 0,
        stopped: line.stopped.clone(),
        urgent: line.urgent.clone(),
    };
    crate::exec::spawn_local(pilot.fly(planner, read_only, inbox, woken)).detach();
    line
}

struct Pilot {
    authority: Weak<Authority>,
    session: String,
    generation: String,
    platform: &'static str,
    commands: HashMap<u64, (String, u64, Option<u64>)>,
    observed_at: u64,
    frame: Option<(u64, u64, u64)>,
    epoch: u64,
    stopped: Arc<AtomicU64>,
    urgent: Arc<Mutex<Urgent>>,
}

impl Pilot {
    async fn fly(
        mut self,
        planner: Arc<Planner>,
        read_only: bool,
        inbox: async_channel::Receiver<(u64, Signal)>,
        woken: async_channel::Receiver<()>,
    ) {
        let (signals, talker_inbox) = async_channel::bounded(32);
        let (outbox, events) = async_channel::bounded(64);
        let pump = async move {
            if read_only {
                self.observe(&signals).await;
            }
            loop {
                let woke = pin!(woken.recv());
                let ordered = pin!(inbox.recv());
                let happened = pin!(events.recv());
                let next = select(woke, select(ordered, happened)).await;
                match next {
                    Either::Left((Ok(()), _)) => {
                        if self.unload(&signals).await {
                            return;
                        }
                    }
                    Either::Right((Either::Left((Ok((order, signal)), _)), _)) => {
                        let obsolete = matches!(signal, Signal::Instruction { .. })
                            && order < self.stopped.load(Ordering::SeqCst);
                        if !obsolete {
                            self.dispatch(signal, &signals).await;
                        }
                    }
                    Either::Right((Either::Right((Ok(event), _)), _)) => {
                        self.handle(event, &signals).await
                    }
                    Either::Left((Err(_), _)) | Either::Right((Either::Left((Err(_), _)), _)) => {
                        self.unload(&signals).await;
                        let _ = signals.send(Signal::Stop).await;
                        return;
                    }
                    Either::Right((Either::Right((Err(_), _)), _)) => return,
                }
            }
        };
        futures_util::join!(talk(planner, read_only, talker_inbox, outbox), pump);
    }

    async fn unload(&mut self, signals: &async_channel::Sender<Signal>) -> bool {
        let pending = mem::take(&mut *self.urgent.lock().unwrap_or_else(|e| e.into_inner()));
        if pending.stop {
            let _ = signals.send(Signal::Stop).await;
            return true;
        }
        if pending.stop_action {
            self.dispatch(Signal::StopAction, signals).await;
        }
        for signal in pending.switches {
            self.dispatch(signal, signals).await;
        }
        false
    }

    async fn dispatch(&mut self, signal: Signal, signals: &async_channel::Sender<Signal>) {
        if matches!(signal, Signal::Pause { .. } | Signal::Resume { .. }) {
            self.frame = None;
            self.commands.clear();
        }
        if matches!(signal, Signal::Resume { .. }) {
            self.epoch += 1;
        }
        let fresh = matches!(signal, Signal::Resume { .. } | Signal::Instruction { .. });
        let _ = signals.send(signal).await;
        if fresh {
            self.observe(signals).await;
        }
    }

    async fn observe(&mut self, signals: &async_channel::Sender<Signal>) {
        let Some(authority) = self.authority.upgrade() else {
            return;
        };
        if !self
            .urgent
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear()
        {
            return;
        }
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
                    epoch: self.epoch,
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

#[cfg(test)]
mod tests {
    use super::*;

    fn line() -> (
        Line,
        async_channel::Receiver<()>,
        async_channel::Receiver<(u64, Signal)>,
    ) {
        let (queue, inbox) = async_channel::bounded(super::super::MAX_SIGNALS + 1);
        let (wake, woken) = async_channel::bounded(1);
        let line = Line {
            queue,
            wake,
            urgent: Arc::default(),
            sent: AtomicU64::new(0),
            stopped: Arc::default(),
        };
        (line, woken, inbox)
    }

    fn pause(reason: &str) -> Signal {
        Signal::Pause {
            reason: reason.into(),
        }
    }

    #[test]
    fn a_saturated_pause_resume_sequence_never_loses_stop_action_or_stop() {
        let (line, woken, _inbox) = line();
        for round in 0..40 {
            line.try_send(pause("user_takeover")).unwrap();
            line.try_send(Signal::Resume { intent: round }).unwrap();
        }
        line.try_send(pause("user_takeover")).unwrap();
        line.try_send(Signal::StopAction).unwrap();
        {
            let urgent = line.urgent.lock().unwrap();
            assert!(urgent.stop_action);
            assert!(!urgent.stop);
            assert!(urgent.switches.len() <= MAX_SWITCHES);
            assert!(matches!(urgent.switches.last(), Some(Signal::Pause { .. })));
            assert!(urgent.switches.windows(2).all(|pair| {
                matches!(pair[0], Signal::Pause { .. }) != matches!(pair[1], Signal::Pause { .. })
            }));
        }
        assert_eq!(woken.len(), 1);
        line.try_send(Signal::Stop).unwrap();
        assert!(line.urgent.lock().unwrap().stop);
        assert_eq!(
            line.stopped.load(Ordering::SeqCst),
            line.sent.load(Ordering::SeqCst)
        );
    }

    #[test]
    fn an_instruction_queued_before_a_stop_action_is_obsolete_and_one_after_it_is_not() {
        let (line, _woken, inbox) = line();
        line.try_send(Signal::Instruction {
            text: "old".into(),
            intent: 2,
        })
        .unwrap();
        line.try_send(Signal::StopAction).unwrap();
        line.try_send(Signal::Instruction {
            text: "new".into(),
            intent: 4,
        })
        .unwrap();
        let floor = line.stopped.load(Ordering::SeqCst);
        let (first, _) = inbox.try_recv().unwrap();
        let (second, _) = inbox.try_recv().unwrap();
        assert!(first < floor);
        assert!(second >= floor);
    }
}
