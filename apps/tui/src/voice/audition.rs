use crate::terminal;
use ycoding_client::{
    Client,
    voice_device::{Audition, AuditionEvent, Provider, VoiceOptions},
};
use ycoding_schema::voice::SAMPLE_RATE;

const ERROR_CHARS: usize = 160;
const WAVEFORM_BARS: usize = 12;
const BARS: [char; 8] = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum AuditionPhase {
    #[default]
    Idle,
    Connecting,
    Playing,
}

enum Handle {
    Native(Audition),
    #[cfg(test)]
    Fake(FakeAudition),
}

impl Handle {
    fn stop(&self) {
        match self {
            Self::Native(audition) => audition.stop(),
            #[cfg(test)]
            Self::Fake(audition) => audition.stop(),
        }
    }

    async fn recv(&self) -> Option<AuditionEvent> {
        match self {
            Self::Native(audition) => audition.events().recv().await.ok(),
            #[cfg(test)]
            Self::Fake(_) => std::future::pending().await,
        }
    }
}

#[derive(Default)]
pub(crate) struct AuditionState {
    generation: u64,
    handle: Option<Handle>,
    pub(crate) phase: AuditionPhase,
    pub(crate) played_samples: u64,
    pub(crate) received_samples: u64,
    pub(crate) waveform: Vec<f32>,
    pub(crate) error: Option<String>,
}

/// The newest waveform bars, shared by the voice preview and the motion example page.
pub(crate) fn wave(waveform: &[f32]) -> String {
    (0..WAVEFORM_BARS)
        .map(|index| {
            let offset = waveform.len().saturating_sub(WAVEFORM_BARS);
            let level = waveform
                .get(offset + index)
                .copied()
                .unwrap_or(0.0)
                .clamp(0.0, 1.0);
            let bucket = ((level * (BARS.len() - 1) as f32).round() as usize).min(BARS.len() - 1);
            BARS[bucket]
        })
        .collect()
}

impl AuditionState {
    pub(crate) fn is_active(&self) -> bool {
        self.handle.is_some()
    }

    pub(crate) fn progress_line(&self) -> Option<String> {
        if self.phase != AuditionPhase::Playing && self.received_samples == 0 {
            return None;
        }
        let played_s = self.played_samples as f64 / f64::from(SAMPLE_RATE);
        let received_s = self.received_samples as f64 / f64::from(SAMPLE_RATE);
        let wave = wave(&self.waveform);
        let percent = if self.received_samples > 0 {
            ((self.played_samples.min(self.received_samples) as f64 / self.received_samples as f64)
                * 100.0)
                .round() as u8
        } else {
            0
        };
        Some(format!(
            "{wave} {played_s:.1}s/{received_s:.1}s ({percent}%)"
        ))
    }

    pub(crate) fn start(&mut self, client: &Client, provider: Provider, options: VoiceOptions) {
        self.start_with(provider, options, |provider, options| {
            Audition::start_sessionless(client, provider, options).map(Handle::Native)
        });
    }

    fn start_with(
        &mut self,
        provider: Provider,
        options: VoiceOptions,
        start: impl FnOnce(Provider, VoiceOptions) -> Result<Handle, String>,
    ) {
        self.stop();
        self.generation = self.generation.wrapping_add(1);
        self.error = None;
        self.clear_progress();
        match start(provider, options) {
            Ok(handle) => {
                self.handle = Some(handle);
                self.phase = AuditionPhase::Connecting;
            }
            Err(error) => self.note_error(&error),
        }
    }

    pub(crate) async fn recv(&self) -> (u64, Option<AuditionEvent>) {
        match &self.handle {
            Some(handle) => (self.generation, handle.recv().await),
            None => std::future::pending().await,
        }
    }

    pub(crate) fn update(&mut self, generation: u64, event: Option<AuditionEvent>) {
        if self.handle.is_none() || generation != self.generation {
            return;
        }
        match event {
            Some(AuditionEvent::Connecting) => {
                self.phase = AuditionPhase::Connecting;
            }
            Some(AuditionEvent::Playing {
                played_samples,
                received_samples,
                level,
            }) => {
                self.phase = AuditionPhase::Playing;
                self.played_samples = played_samples;
                self.received_samples = received_samples;
                let clamped = level.clamp(0.0, 1.0);
                if self.waveform.len() == WAVEFORM_BARS {
                    self.waveform.remove(0);
                }
                self.waveform.push(clamped);
            }
            Some(AuditionEvent::Ended) => {
                self.release();
                self.error = None;
            }
            Some(AuditionEvent::Failed(error)) => {
                self.release();
                self.note_error(&error);
            }
            None => {
                self.release();
                self.note_error("Voice preview stopped unexpectedly");
            }
        }
    }

    pub(crate) fn stop(&mut self) {
        if let Some(handle) = self.handle.take() {
            handle.stop();
        }
        self.phase = AuditionPhase::Idle;
        self.clear_progress();
    }

    pub(crate) fn reset(&mut self) {
        self.stop();
        self.generation = self.generation.wrapping_add(1);
        self.error = None;
    }

    fn clear_progress(&mut self) {
        self.played_samples = 0;
        self.received_samples = 0;
        self.waveform.clear();
    }

    fn release(&mut self) {
        self.handle = None;
        self.phase = AuditionPhase::Idle;
        self.clear_progress();
    }

    fn note_error(&mut self, error: &str) {
        let mut chars = error.chars();
        let mut bounded: String = chars.by_ref().take(ERROR_CHARS).collect();
        if chars.next().is_some() {
            bounded.push('…');
        }
        self.error = Some(terminal::safe(&bounded));
    }
}

#[cfg(test)]
#[derive(Clone, Default)]
struct FakeAudition(std::rc::Rc<std::cell::Cell<usize>>);

#[cfg(test)]
impl FakeAudition {
    fn stop(&self) {
        self.0.set(self.0.get() + 1);
    }

    fn stops(&self) -> usize {
        self.0.get()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn meeting_clip_does_not_talk_over_a_voice_audition_or_stop_it() {
        let mut app = crate::session::App::meeting_clip_fixture(None);
        let fake = FakeAudition::default();
        app.voice
            .audition
            .start_with(Provider::GeminiLive, VoiceOptions::default(), |_, _| {
                Ok(Handle::Fake(fake.clone()))
            });
        let generation = app.voice.audition.generation;
        let size = (80, 24);
        for event in [
            AuditionEvent::Connecting,
            AuditionEvent::Playing {
                played_samples: 10,
                received_samples: 20,
                level: 0.5,
            },
        ] {
            app.voice.audition.update(generation, Some(event));
            app.press(terminal::Key::Char(' '), size);
            let text = crate::testing::grid(&crate::view::frame(&app, size))
                .rows()
                .join("\n");
            assert!(
                text.contains("Stop Voice") && text.contains("Space play"),
                "{text}"
            );
            assert!(!app.voice.is_active());
            assert!(app.voice.audition.is_active());
            assert_eq!(fake.stops(), 0);
        }
        app.voice
            .audition
            .update(generation, Some(AuditionEvent::Ended));
        app.press(terminal::Key::Char(' '), size);
        let text = crate::testing::grid(&crate::view::frame(&app, size))
            .rows()
            .join("\n");
        assert!(
            text.contains("Playback unavailable") && !text.contains("Stop Voice"),
            "{text}"
        );
    }

    #[test]
    fn audition_lifecycle_tracks_generation_progress_and_discards_stale_events() {
        let mut state = AuditionState::default();
        assert!(state.progress_line().is_none());
        let first = FakeAudition::default();
        state.start_with(Provider::OpenAIRealtime, VoiceOptions::default(), |_, _| {
            Ok(Handle::Fake(first.clone()))
        });
        let gen1 = state.generation;
        assert_eq!(state.phase, AuditionPhase::Connecting);
        assert!(state.is_active());

        state.update(
            gen1,
            Some(AuditionEvent::Playing {
                played_samples: 12_000,
                received_samples: 24_000,
                level: 0.75,
            }),
        );
        assert_eq!(state.phase, AuditionPhase::Playing);
        assert_eq!(state.played_samples, 12_000);
        assert_eq!(state.received_samples, 24_000);
        let progress = state.progress_line().expect("progress line");
        assert!(progress.contains("0.5s/1.0s (50%)"), "{progress}");
        assert!(progress.contains('▆'), "{progress}");

        let second = FakeAudition::default();
        state.start_with(Provider::GeminiLive, VoiceOptions::default(), |_, _| {
            Ok(Handle::Fake(second.clone()))
        });
        let gen2 = state.generation;
        assert_eq!(first.stops(), 1);
        assert_ne!(gen1, gen2);
        assert_eq!(state.phase, AuditionPhase::Connecting);
        assert!(state.progress_line().is_none());

        state.update(gen1, Some(AuditionEvent::Failed("stale error".into())));
        assert!(state.is_active());
        assert_eq!(state.phase, AuditionPhase::Connecting);
        assert!(state.error.is_none());

        state.update(gen2, Some(AuditionEvent::Ended));
        assert!(!state.is_active());
        assert_eq!(state.phase, AuditionPhase::Idle);
        assert!(state.progress_line().is_none());
        assert!(state.error.is_none());
    }

    #[test]
    fn audition_failure_releases_handle_and_bounds_error() {
        let mut state = AuditionState::default();
        state.start_with(Provider::OpenAIRealtime, VoiceOptions::default(), |_, _| {
            Ok(Handle::Fake(FakeAudition::default()))
        });
        let generation = state.generation;
        let long = "x".repeat(400);
        state.update(generation, Some(AuditionEvent::Failed(long)));
        assert!(!state.is_active());
        assert_eq!(state.phase, AuditionPhase::Idle);
        assert!(state.error.as_deref().unwrap().len() < 200);
    }
}
