use super::{Error, Event, Prepared, Request};
use crate::llm::{FinishReason, Role};
use std::{
    future::Future,
    pin::Pin,
    sync::{Arc, Mutex},
};

pub type Check = Arc<dyn Fn() -> Pin<Box<dyn Future<Output = bool> + Send>> + Send + Sync>;

#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Inclusion {
    Sent,
    Retained,
    Dropped,
    #[default]
    Unknown,
}

#[derive(Default, Clone, Debug)]
pub struct ContextWindow {
    slots: Vec<(usize, Inclusion)>,
    complete: bool,
    controls: bool,
}

impl ContextWindow {
    pub fn slot(&self, slot: usize) -> Inclusion {
        self.slots
            .iter()
            .find_map(|&(id, state)| (id == slot).then_some(state))
            .unwrap_or(if self.complete {
                Inclusion::Dropped
            } else {
                Inclusion::Unknown
            })
    }

    pub fn complete(&self) -> bool {
        self.complete
    }

    pub fn admits_control(&self) -> bool {
        self.controls
    }

    fn from_request(request: &Request, previous: Option<usize>, verified: bool) -> Self {
        let (omitted, retained, opaque) = match request.model.route.protocol.id() {
            "openai-responses" | "openrouter-responses" => {
                let (omitted, start, opaque) = crate::openai_responses::message_window(request);
                if previous.is_none() && start.is_some() && !verified {
                    return Self::default();
                }
                (omitted, previous.or(start).unwrap_or(0), opaque)
            }
            "anthropic-messages" | "gemini" | "openai-chat" | "google-interactions" => {
                (0, 0, false)
            }
            _ => return Self::default(),
        };
        let slots = request
            .messages
            .iter()
            .enumerate()
            .filter_map(|(index, message)| {
                let slot = message.context_slot?;
                let state = if index < omitted {
                    Inclusion::Dropped
                } else if index < retained {
                    Inclusion::Retained
                } else {
                    Inclusion::Sent
                };
                Some((slot, state))
            })
            .collect();
        Self {
            slots,
            complete: !opaque,
            controls: true,
        }
    }
}

#[derive(Default, Clone, Debug)]
pub struct HandoffState {
    pub sends: u32,
    pub rejected: bool,
    pub confirmed: bool,
    pub context: ContextWindow,
}

struct Trace {
    state: Mutex<HandoffState>,
    check: Option<Check>,
    verified: bool,
}

#[derive(Clone, Default)]
pub struct Handoff(Option<Arc<Trace>>);

impl Handoff {
    pub fn new(verified_continuation: bool, check: Option<Check>) -> Self {
        Self(Some(Arc::new(Trace {
            state: Mutex::default(),
            check,
            verified: verified_continuation,
        })))
    }

    pub fn state(&self) -> HandoffState {
        self.0
            .as_ref()
            .map(|trace| {
                trace
                    .state
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone()
            })
            .unwrap_or_default()
    }

    pub async fn validate(&self) -> Result<(), Error> {
        if let Some(check) = self.0.as_ref().and_then(|trace| trace.check.as_ref())
            && !check().await
        {
            return Err(Error::invalid("Provider context authorization changed"));
        }
        Ok(())
    }

    fn dispatched(&self, context: ContextWindow) {
        if let Some(trace) = &self.0 {
            let mut state = trace.state.lock().unwrap_or_else(|e| e.into_inner());
            *state = HandoffState {
                sends: state.sends.saturating_add(1),
                context,
                ..HandoffState::default()
            };
        }
    }

    pub(super) fn on_enqueue(&self) -> Option<Box<dyn FnOnce() + Send>> {
        self.0.as_ref()?;
        let handoff = self.clone();
        Some(Box::new(move || {
            handoff.dispatched(ContextWindow::default())
        }))
    }

    pub(crate) async fn send(
        &self,
        prepared: &Prepared,
        previous: Option<usize>,
    ) -> Result<(), Error> {
        if let Some(trace) = &self.0 {
            let context = ContextWindow::from_request(&prepared.request, previous, trace.verified);
            self.validate().await?;
            self.dispatched(context);
        }
        Ok(())
    }

    pub(super) fn rejected(&self) {
        if let Some(trace) = &self.0 {
            trace
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .rejected = true;
        }
    }

    pub(super) fn received(&self, event: &Event) {
        if let Some(trace) = &self.0
            && match event {
                Event::TextDelta(value) | Event::ReasoningDelta(value) => !value.text.is_empty(),
                Event::ToolCall(_) | Event::ToolResult(_) => true,
                Event::Finish(finish) | Event::StepFinish { finish, .. } => {
                    !matches!(finish.reason, FinishReason::Error | FinishReason::Unknown)
                }
                _ => false,
            }
        {
            let mut state = trace.state.lock().unwrap_or_else(|e| e.into_inner());
            state.sends = state.sends.max(1);
            state.confirmed = state.sends > 0 && !state.rejected;
        }
    }

    pub(super) fn language(&self, request: &Request) -> LanguageHandoff {
        let mut users = Vec::new();
        let mut index = 0;
        for message in &request.messages {
            if message.role == Role::User {
                if let Some(slot) = message.context_slot {
                    users.push((slot, index));
                }
                index += 1;
            }
        }
        LanguageHandoff {
            trace: self.clone(),
            users,
            count: index,
        }
    }
}

impl Prepared {
    pub fn input_context(&self) -> ContextWindow {
        ContextWindow::from_request(&self.request, None, false)
    }
}

#[derive(Default, Clone)]
pub struct LanguageHandoff {
    trace: Handoff,
    users: Vec<(usize, usize)>,
    count: usize,
}

impl LanguageHandoff {
    pub async fn validate(&self) -> Result<(), Error> {
        self.trace.validate().await
    }

    pub fn on_enqueue(&self) -> Option<Box<dyn FnOnce() + Send>> {
        self.trace.on_enqueue()
    }

    pub fn dispatched(&self, users: &[Inclusion], controls: bool) {
        let context = if users.len() != self.count {
            ContextWindow::default()
        } else {
            ContextWindow {
                slots: self
                    .users
                    .iter()
                    .map(|&(slot, index)| (slot, users[index]))
                    .collect(),
                complete: !users.contains(&Inclusion::Unknown),
                controls,
            }
        };
        self.trace.dispatched(context);
    }
}
