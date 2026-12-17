use super::live::{Rendered, Synth};
use async_channel::{Receiver, Sender};
use std::collections::VecDeque;
use ycoding_schema::voice::FRAME_SAMPLES;

const ENDED_EARLY: &str =
    "The voice service ended the spoken summary before it finished. Live control keeps listening.";
const CLOUD_ONLY: &str = "The selected cloud voice speaks only Live control summaries.";

pub(super) enum Chunk {
    Pcm(Vec<i16>),
    End,
    Failed(String),
}

pub(super) struct Stream {
    pub(super) chunks: Receiver<Chunk>,
    pub(super) cancel: Sender<()>,
    pub(super) interrupted: Receiver<()>,
}

pub(super) trait Opener {
    fn open(&mut self, generation: &str, intent: u64) -> Stream;
}

pub(super) struct Neural<O> {
    opener: O,
    stream: Option<Stream>,
    pending: VecDeque<i16>,
    ended: bool,
}

impl<O: Opener> Neural<O> {
    pub(super) fn new(opener: O) -> Self {
        Self {
            opener,
            stream: None,
            pending: VecDeque::new(),
            ended: false,
        }
    }
}

impl<O: Opener> Synth for Neural<O> {
    fn speak(&mut self, _text: &str) -> Result<(), String> {
        Err(CLOUD_ONLY.into())
    }

    fn speak_live(&mut self, _text: &str, generation: &str, intent: u64) -> Result<(), String> {
        self.cancel();
        self.stream = Some(self.opener.open(generation, intent));
        Ok(())
    }

    fn read(&mut self, frame: &mut [i16; FRAME_SAMPLES]) -> Rendered {
        while self.pending.len() < FRAME_SAMPLES && !self.ended {
            let Some(stream) = &self.stream else {
                return Rendered::Done;
            };
            match stream.chunks.try_recv() {
                Ok(Chunk::Pcm(samples)) => self.pending.extend(samples),
                Ok(Chunk::End) => self.ended = true,
                Ok(Chunk::Failed(reason)) => {
                    self.cancel();
                    return Rendered::Failed(reason);
                }
                Err(async_channel::TryRecvError::Empty) => return Rendered::Waiting,
                Err(async_channel::TryRecvError::Closed) => {
                    self.cancel();
                    return Rendered::Failed(ENDED_EARLY.into());
                }
            }
        }
        if self.pending.is_empty() {
            self.cancel();
            return Rendered::Done;
        }
        for slot in frame.iter_mut() {
            *slot = self.pending.pop_front().unwrap_or(0);
        }
        Rendered::Frame
    }

    fn interrupted(&mut self) -> bool {
        self.stream
            .as_ref()
            .is_some_and(|stream| stream.interrupted.try_recv().is_ok())
    }

    fn cancel(&mut self) {
        if let Some(stream) = self.stream.take() {
            stream.cancel.close();
        }
        self.pending.clear();
        self.ended = false;
    }
}

#[cfg(target_os = "macos")]
pub(super) struct Cloud {
    pub(super) client: crate::Client,
    pub(super) start: ycoding_schema::voice::VoiceStart,
}

#[cfg(target_os = "macos")]
impl Opener for Cloud {
    fn open(&mut self, generation: &str, intent: u64) -> Stream {
        let (chunk, chunks) = async_channel::bounded(64);
        let (cancel, cancelled) = async_channel::bounded(1);
        let mut start = self.start.clone();
        start.client_epoch = super::macos::epoch();
        start.options.preview = false;
        start.options.live_generation = Some(generation.to_owned());
        start.options.live_intent = Some(intent);
        let (interrupt, interrupted) = async_channel::bounded(1);
        compio::runtime::spawn(summary(
            self.client.clone(),
            start,
            chunk,
            cancelled,
            interrupt,
        ))
        .detach();
        Stream {
            chunks,
            cancel,
            interrupted,
        }
    }
}

#[cfg(target_os = "macos")]
async fn summary(
    client: crate::Client,
    start: ycoding_schema::voice::VoiceStart,
    chunks: Sender<Chunk>,
    cancelled: Receiver<()>,
    interrupt: Sender<()>,
) {
    use futures_util::{FutureExt, select_biased};
    use std::time::Duration;
    use ycoding_schema::voice::{VoiceEvent, VoiceStatus};
    let opening = compio::time::timeout(Duration::from_secs(15), client.start_voice(start)).fuse();
    futures_util::pin_mut!(opening);
    let stream = select_biased! {
        _ = cancelled.recv().fuse() => return,
        result = opening => match result {
            Ok(Ok(stream)) => stream,
            Ok(Err(error)) => {
                let _ = chunks.try_send(Chunk::Failed(format!("The selected cloud voice could not start: {error}. Check the provider profile in Voice & audio or choose the system voice.")));
                return;
            }
            Err(_) => {
                let _ = chunks.try_send(Chunk::Failed("The selected cloud voice did not answer within 15 seconds. Live control keeps listening; check the connection or choose the system voice.".into()));
                return;
            }
        },
    };
    let deadline = compio::time::sleep(Duration::from_secs(60)).fuse();
    futures_util::pin_mut!(deadline);
    loop {
        let event = select_biased! {
            _ = cancelled.recv().fuse() => break,
            _ = deadline => {
                let _ = chunks.try_send(Chunk::Failed("The spoken summary took longer than 60 seconds and was stopped.".into()));
                break;
            }
            event = stream.recv().fuse() => event,
        };
        let chunk = match event {
            Some(VoiceEvent::Audio { pcm, .. }) => Chunk::Pcm(
                pcm.as_chunks::<2>()
                    .0
                    .iter()
                    .map(|&pair| i16::from_le_bytes(pair))
                    .collect(),
            ),
            Some(VoiceEvent::Status(VoiceStatus::Interrupted)) => {
                let _ = interrupt.try_send(());
                continue;
            }
            Some(VoiceEvent::Status(_)) => continue,
            Some(VoiceEvent::Error(error)) => Chunk::Failed(super::voice_error(error).into()),
            Some(VoiceEvent::End) => Chunk::End,
            None => Chunk::Failed(ENDED_EARLY.into()),
        };
        let last = !matches!(chunk, Chunk::Pcm(_));
        let sent = select_biased! {
            _ = cancelled.recv().fuse() => false,
            result = chunks.send(chunk).fuse() => result.is_ok(),
        };
        if last || !sent {
            break;
        }
    }
    let _ = stream.stop();
}
