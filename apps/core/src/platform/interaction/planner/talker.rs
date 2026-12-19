use super::{Error, Frame, Input, MAX_TASK, Observation, Plan, Planner, Step};
use futures_util::future::{Either, LocalBoxFuture, select};
use std::{collections::VecDeque, pin::pin, sync::Arc};

const MAX_RECENT: usize = 5;
const MAX_STEPS: u32 = 8;
const MAX_INSTRUCTIONS: usize = 8;
const TRIMMED: &str = "Earlier instructions were trimmed.";

#[derive(Clone, Debug, PartialEq)]
pub enum Signal {
    Instruction { text: String, intent: u64 },
    Speech,
    SpeechEnded,
    Observation(Observation),
    Frame(Frame),
    Outcome(String),
    Pause { reason: String },
    Resume { intent: u64 },
    StopAction,
    Stop,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    Begin {
        proposal: u64,
        intent: u64,
        revision: u64,
        captured_ms: Option<u64>,
    },
    Delta {
        proposal: u64,
        text: String,
    },
    Ready {
        proposal: u64,
        intent: u64,
        captured_ms: Option<u64>,
        plan: Plan,
    },
    Cancelled {
        proposal: u64,
        reason: String,
    },
}

struct Task {
    instructions: VecDeque<String>,
    intent: u64,
    steps: u32,
    planned: Option<u64>,
}

impl Task {
    fn text(&self) -> String {
        let last = self.instructions.len().saturating_sub(1);
        let mut lines = VecDeque::new();
        let mut used = 0;
        for (index, instruction) in self.instructions.iter().enumerate().rev() {
            let line = match index {
                0 => instruction.clone(),
                _ => format!("Correction: {instruction}"),
            };
            let size = line.chars().count() + 1;
            if index != last && used + size + TRIMMED.len() > MAX_TASK {
                lines.push_front(TRIMMED.to_owned());
                break;
            }
            used += size;
            lines.push_front(line);
        }
        Vec::from(lines).join("\n")
    }
}

struct Flight {
    proposal: u64,
    intent: u64,
    captured_ms: Option<u64>,
    plan: LocalBoxFuture<'static, Result<Plan, Error>>,
}

struct Talker {
    planner: Arc<Planner>,
    read_only: bool,
    events: async_channel::Sender<Event>,
    task: Option<Task>,
    observation: Option<Observation>,
    frame: Option<Frame>,
    newest_frame_ms: u64,
    epoch: u64,
    recent: VecDeque<String>,
    flight: Option<Flight>,
    held: Option<Event>,
    speaking: bool,
    paused: bool,
    proposals: u64,
}

pub async fn talk(
    planner: Arc<Planner>,
    read_only: bool,
    signals: async_channel::Receiver<Signal>,
    events: async_channel::Sender<Event>,
) {
    let mut talker = Talker {
        planner,
        read_only,
        events,
        task: None,
        observation: None,
        frame: None,
        newest_frame_ms: 0,
        epoch: 0,
        recent: VecDeque::new(),
        flight: None,
        held: None,
        speaking: false,
        paused: false,
        proposals: 0,
    };
    loop {
        let next = match talker.flight.as_mut() {
            None => Either::Left(signals.recv().await),
            Some(flight) => match select(pin!(signals.recv()), flight.plan.as_mut()).await {
                Either::Left((signal, _)) => Either::Left(signal),
                Either::Right((plan, _)) => Either::Right(plan),
            },
        };
        match next {
            Either::Left(Ok(Signal::Stop) | Err(_)) => {
                talker.cancel("stopped").await;
                return;
            }
            Either::Left(Ok(signal)) => talker.receive(signal).await,
            Either::Right(plan) => talker.settle(plan).await,
        }
    }
}

impl Talker {
    async fn emit(&self, event: Event) {
        let _ = self.events.send(event).await;
    }

    async fn receive(&mut self, signal: Signal) {
        match signal {
            Signal::Instruction { text, intent } => {
                self.speaking = false;
                self.cancel("superseded").await;
                let mut instructions = self
                    .task
                    .take()
                    .map(|task| task.instructions)
                    .unwrap_or_default();
                if instructions.len() == MAX_INSTRUCTIONS {
                    instructions.pop_front();
                }
                instructions.push_back(text);
                self.observation = None;
                self.task = Some(Task {
                    instructions,
                    intent,
                    steps: 0,
                    planned: None,
                });
            }
            Signal::Speech => self.speaking = true,
            Signal::SpeechEnded => {
                self.speaking = false;
                if let Some(ready) = self.held.take() {
                    self.emit(ready).await;
                }
            }
            Signal::Observation(observation) => {
                self.observation = Some(observation);
                self.propose().await;
            }
            Signal::Frame(frame) => {
                if !self.paused
                    && frame.epoch == self.epoch
                    && frame.captured_ms > self.newest_frame_ms
                {
                    self.newest_frame_ms = frame.captured_ms;
                    self.frame = Some(frame);
                }
            }
            Signal::Outcome(outcome) => {
                if self.recent.len() == MAX_RECENT {
                    self.recent.pop_front();
                }
                self.recent.push_back(outcome);
            }
            Signal::Pause { reason } => {
                self.cancel(&reason).await;
                self.paused = true;
                self.frame = None;
            }
            Signal::Resume { intent } => {
                self.paused = false;
                self.observation = None;
                self.frame = None;
                self.newest_frame_ms = 0;
                self.epoch += 1;
                if let Some(task) = &mut self.task {
                    task.intent = intent;
                    task.planned = None;
                }
            }
            Signal::StopAction => {
                self.cancel("stop_action").await;
                self.task = None;
            }
            Signal::Stop => {}
        }
    }

    async fn cancel(&mut self, reason: &str) {
        let pending = self
            .flight
            .take()
            .map(|flight| flight.proposal)
            .or_else(|| match self.held.take() {
                Some(Event::Ready { proposal, .. }) => Some(proposal),
                _ => None,
            });
        if let Some(proposal) = pending {
            self.emit(Event::Cancelled {
                proposal,
                reason: reason.into(),
            })
            .await;
        }
    }

    async fn propose(&mut self) {
        let (Some(task), Some(observation)) = (&mut self.task, &self.observation) else {
            return;
        };
        if self.paused
            || self.flight.is_some()
            || self.held.is_some()
            || task.planned == Some(observation.revision)
            || task.steps == MAX_STEPS
        {
            return;
        }
        task.steps += 1;
        task.planned = Some(observation.revision);
        let (intent, revision) = (task.intent, observation.revision);
        self.proposals += 1;
        let proposal = self.proposals;
        let captured_ms = self.frame.as_ref().map(|frame| frame.captured_ms);
        let planner = self.planner.clone();
        let events = self.events.clone();
        let (text, observation, frame, read_only) = (
            task.text(),
            observation.clone(),
            self.frame.clone(),
            self.read_only,
        );
        let recent = self.recent.iter().cloned().collect::<Vec<_>>();
        self.flight = Some(Flight {
            proposal,
            intent,
            captured_ms,
            plan: Box::pin(async move {
                let input = Input {
                    task: &text,
                    revision: observation.revision,
                    observation: &observation,
                    recent: &recent,
                    frame: frame.as_ref(),
                    read_only,
                };
                let mut delta = |text: &str| {
                    let _ = events.try_send(Event::Delta {
                        proposal,
                        text: text.into(),
                    });
                };
                planner
                    .plan_streaming(input, std::future::pending(), &mut delta)
                    .await
            }),
        });
        self.emit(Event::Begin {
            proposal,
            intent,
            revision,
            captured_ms,
        })
        .await;
    }

    async fn settle(&mut self, plan: Result<Plan, Error>) {
        let Some(flight) = self.flight.take() else {
            return;
        };
        let plan = match plan {
            Ok(plan) => plan,
            Err(_) => {
                self.task = None;
                self.emit(Event::Cancelled {
                    proposal: flight.proposal,
                    reason: "planner_offline".into(),
                })
                .await;
                return;
            }
        };
        if !matches!(plan.step, Step::Act { .. }) {
            self.task = None;
        }
        let ready = Event::Ready {
            proposal: flight.proposal,
            intent: flight.intent,
            captured_ms: flight.captured_ms,
            plan,
        };
        if self.speaking {
            self.held = Some(ready);
            return;
        }
        self.emit(ready).await;
    }
}
