use std::fmt;

const SAMPLE_RATE_HZ: usize = 16_000;
const FRAME_SAMPLES: usize = SAMPLE_RATE_HZ / 100;
const MAX_UTTERANCE_SAMPLES: usize = SAMPLE_RATE_HZ * 30;
const IDLE_ONSET_FRAMES: usize = 20;
const BUSY_ONSET_FRAMES: usize = 30;
const SILENCE_FRAMES: usize = 70;
const IDLE_MIN_RMS: f64 = 655.0;
const BUSY_MIN_RMS: f64 = 2_621.0;
const INITIAL_NOISE_FLOOR_RMS: f64 = 200.0;
const MIN_NOISE_FLOOR_RMS: f64 = 100.0;
const MAX_NOISE_FLOOR_RMS: f64 = 4_000.0;
const IDLE_NOISE_MULTIPLIER: f64 = 3.0;
const BUSY_NOISE_MULTIPLIER: f64 = 4.0;
const HOLD_RATIO: f64 = 0.7;
const MAX_ONSET_ZCR: f64 = 0.42;
const NOISE_FALL_RATE: f64 = 0.25;
const NOISE_RISE_FACTOR: f64 = 1.03;

#[derive(Clone, PartialEq, Eq)]
pub enum TurnEvent {
    Interrupt,
    Speech(Vec<i16>),
}

impl fmt::Debug for TurnEvent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Interrupt => f.write_str("TurnEvent::Interrupt"),
            Self::Speech(samples) => f
                .debug_struct("TurnEvent::Speech")
                .field("samples", &samples.len())
                .finish(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Idle,
    Candidate {
        frames: usize,
    },
    Speaking {
        interrupted: bool,
        busy_frames: usize,
        silence_frames: usize,
    },
}

pub struct TurnDetector {
    state: State,
    buffer: Vec<i16>,
    pending: [i16; FRAME_SAMPLES],
    pending_len: usize,
    completed: Option<Vec<i16>>,
    noise_floor_rms: f64,
}

impl Default for TurnDetector {
    fn default() -> Self {
        Self {
            state: State::Idle,
            buffer: Vec::new(),
            pending: [0; FRAME_SAMPLES],
            pending_len: 0,
            completed: None,
            noise_floor_rms: INITIAL_NOISE_FLOOR_RMS,
        }
    }
}

impl fmt::Debug for TurnDetector {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TurnDetector")
            .field("state", &self.state)
            .field("buffered_samples", &self.buffer.len())
            .field("pending_samples", &self.pending_len)
            .field("has_completed", &self.completed.is_some())
            .field("noise_floor_rms", &(self.noise_floor_rms.round() as u32))
            .finish()
    }
}

impl TurnDetector {
    pub fn reset(&mut self) {
        self.state = State::Idle;
        self.buffer.clear();
        self.pending_len = 0;
        self.completed = None;
        self.noise_floor_rms = INITIAL_NOISE_FLOOR_RMS;
    }

    pub fn push(&mut self, pcm: &[i16], busy: bool) -> Option<TurnEvent> {
        let mut emitted = self.completed.take().map(TurnEvent::Speech);
        let mut offset = 0usize;

        if self.pending_len > 0 {
            let needed = FRAME_SAMPLES - self.pending_len;
            let take = needed.min(pcm.len());
            self.pending[self.pending_len..self.pending_len + take].copy_from_slice(&pcm[..take]);
            self.pending_len += take;
            offset += take;
            if self.pending_len == FRAME_SAMPLES {
                let frame = self.pending;
                self.pending_len = 0;
                self.process_frame(&frame, busy, &mut emitted);
            }
        }

        while offset + FRAME_SAMPLES <= pcm.len() {
            let end = offset + FRAME_SAMPLES;
            let frame: &[i16; FRAME_SAMPLES] = pcm[offset..end]
                .try_into()
                .expect("slice length matches FRAME_SAMPLES");
            self.process_frame(frame, busy, &mut emitted);
            offset = end;
        }

        if offset < pcm.len() {
            let tail = &pcm[offset..];
            self.pending[..tail.len()].copy_from_slice(tail);
            self.pending_len = tail.len();
        }

        emitted
    }

    pub fn finish(&mut self) -> Option<Vec<i16>> {
        let utterance = self.completed.take().or_else(|| {
            matches!(self.state, State::Speaking { .. }).then(|| std::mem::take(&mut self.buffer))
        });
        self.reset();
        utterance
    }

    pub fn idle(&self) -> bool {
        self.state == State::Idle
    }

    pub fn speech(&self) -> &[i16] {
        if matches!(self.state, State::Speaking { .. }) {
            &self.buffer
        } else {
            &[]
        }
    }

    fn idle_threshold(&self) -> f64 {
        IDLE_MIN_RMS.max(self.noise_floor_rms * IDLE_NOISE_MULTIPLIER)
    }

    fn busy_threshold(&self) -> f64 {
        BUSY_MIN_RMS.max(self.noise_floor_rms * BUSY_NOISE_MULTIPLIER)
    }

    fn adapt_noise_floor(&mut self, rms: f64, busy: bool) {
        let target = rms.clamp(MIN_NOISE_FLOOR_RMS, MAX_NOISE_FLOOR_RMS);
        if target < self.noise_floor_rms {
            self.noise_floor_rms += (target - self.noise_floor_rms) * NOISE_FALL_RATE;
        } else if !busy {
            self.noise_floor_rms = (self.noise_floor_rms * NOISE_RISE_FACTOR)
                .min(target)
                .min(MAX_NOISE_FLOOR_RMS);
        }
    }

    fn record_event(&mut self, event: TurnEvent, emitted: &mut Option<TurnEvent>) {
        if emitted.is_none() {
            *emitted = Some(event);
        } else if let TurnEvent::Speech(utterance) = event
            && self.completed.is_none()
        {
            self.completed = Some(utterance);
        }
    }

    fn append_bounded(&mut self, frame: &[i16; FRAME_SAMPLES]) {
        let remaining = MAX_UTTERANCE_SAMPLES.saturating_sub(self.buffer.len());
        let copy = remaining.min(FRAME_SAMPLES);
        self.buffer.extend_from_slice(&frame[..copy]);
    }

    fn finish_utterance(&mut self, emitted: &mut Option<TurnEvent>) {
        let utterance = std::mem::take(&mut self.buffer);
        self.state = State::Idle;
        self.record_event(TurnEvent::Speech(utterance), emitted);
    }

    fn process_frame(
        &mut self,
        frame: &[i16; FRAME_SAMPLES],
        busy: bool,
        emitted: &mut Option<TurnEvent>,
    ) {
        let (rms, zcr) = frame_stats(frame);
        let onset_threshold = if busy {
            self.busy_threshold()
        } else {
            self.idle_threshold()
        };
        let onset_speech = rms >= onset_threshold && zcr <= MAX_ONSET_ZCR;
        let hold_threshold = onset_threshold * HOLD_RATIO;

        match self.state {
            State::Idle => {
                if onset_speech {
                    self.append_bounded(frame);
                    self.state = State::Candidate { frames: 1 };
                } else {
                    self.adapt_noise_floor(rms, busy);
                }
            }
            State::Candidate { frames } => {
                if !onset_speech {
                    self.buffer.clear();
                    self.state = State::Idle;
                    self.adapt_noise_floor(rms, busy);
                    return;
                }
                self.append_bounded(frame);
                let frames = frames + 1;
                if busy && frames >= BUSY_ONSET_FRAMES {
                    self.state = State::Speaking {
                        interrupted: true,
                        busy_frames: 0,
                        silence_frames: 0,
                    };
                    self.record_event(TurnEvent::Interrupt, emitted);
                } else if !busy && frames >= IDLE_ONSET_FRAMES {
                    self.state = State::Speaking {
                        interrupted: false,
                        busy_frames: 0,
                        silence_frames: 0,
                    };
                } else {
                    self.state = State::Candidate { frames };
                }
            }
            State::Speaking {
                mut interrupted,
                mut busy_frames,
                mut silence_frames,
            } => {
                self.append_bounded(frame);
                if busy && !interrupted && onset_speech {
                    busy_frames += 1;
                    if busy_frames >= BUSY_ONSET_FRAMES {
                        interrupted = true;
                        busy_frames = 0;
                        self.record_event(TurnEvent::Interrupt, emitted);
                    }
                } else {
                    busy_frames = 0;
                }
                if rms >= hold_threshold {
                    silence_frames = 0;
                } else {
                    silence_frames += 1;
                }
                if silence_frames >= SILENCE_FRAMES || self.buffer.len() >= MAX_UTTERANCE_SAMPLES {
                    self.finish_utterance(emitted);
                } else {
                    self.state = State::Speaking {
                        interrupted,
                        busy_frames,
                        silence_frames,
                    };
                }
            }
        }
    }
}

fn frame_stats(frame: &[i16; FRAME_SAMPLES]) -> (f64, f64) {
    let sum: f64 = frame.iter().map(|&sample| f64::from(sample)).sum();
    let mean = sum / frame.len() as f64;
    let mut energy = 0.0;
    let mut crossings = 0usize;
    let mut prev_pos = f64::from(frame[0]) - mean >= 0.0;
    for (idx, &sample) in frame.iter().enumerate() {
        let centered = f64::from(sample) - mean;
        energy += centered * centered;
        if idx > 0 {
            let pos = centered >= 0.0;
            if pos != prev_pos {
                crossings += 1;
                prev_pos = pos;
            }
        }
    }
    let rms = (energy / frame.len() as f64).sqrt();
    let zcr = crossings as f64 / (frame.len() - 1) as f64;
    (rms, zcr)
}

#[cfg(test)]
mod tests {
    use super::{TurnDetector, TurnEvent};

    const SAMPLE_RATE: usize = 16_000;
    const CHUNK_100MS: usize = SAMPLE_RATE / 10;
    const MAX_SAMPLES: usize = SAMPLE_RATE * 30;

    struct Noise(u64);

    impl Noise {
        fn next(&mut self) -> f64 {
            self.0 = self
                .0
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            ((self.0 >> 33) as f64 / (1u64 << 31) as f64) * 2.0 - 1.0
        }
    }

    fn tone(len: usize, freq_hz: f64, amplitude: f64) -> Vec<i16> {
        (0..len)
            .map(|i| {
                let sample = (2.0 * std::f64::consts::PI * freq_hz * i as f64 / SAMPLE_RATE as f64)
                    .sin()
                    * amplitude;
                sample.clamp(f64::from(i16::MIN), f64::from(i16::MAX)) as i16
            })
            .collect()
    }

    fn voiced(len: usize, amplitude: f64) -> Vec<i16> {
        (0..len)
            .map(|i| {
                let t = i as f64 / SAMPLE_RATE as f64;
                let sample: f64 = (1..=6)
                    .map(|harmonic| {
                        let h = f64::from(harmonic);
                        (2.0 * std::f64::consts::PI * 150.0 * h * t).sin() / h
                    })
                    .sum::<f64>()
                    * amplitude;
                sample.clamp(f64::from(i16::MIN), f64::from(i16::MAX)) as i16
            })
            .collect()
    }

    fn broadband_noise(seed: u64, len: usize, rms: f64) -> Vec<i16> {
        let mut rng = Noise(seed);
        let peak = rms * 3_f64.sqrt();
        (0..len)
            .map(|_| (rng.next() * peak).clamp(f64::from(i16::MIN), f64::from(i16::MAX)) as i16)
            .collect()
    }

    fn push_chunks(detector: &mut TurnDetector, pcm: &[i16], busy: bool) -> Vec<TurnEvent> {
        pcm.chunks(CHUNK_100MS)
            .filter_map(|chunk| detector.push(chunk, busy))
            .collect()
    }

    #[test]
    fn rejects_silence_dc_offset_brief_clicks_and_broadband_noise() {
        let mut detector = TurnDetector::default();

        assert_eq!(detector.push(&[], false), None);
        assert_eq!(detector.push(&[], true), None);

        assert!(push_chunks(&mut detector, &vec![0i16; SAMPLE_RATE * 2], false).is_empty());
        assert!(push_chunks(&mut detector, &vec![5_000i16; SAMPLE_RATE * 2], false).is_empty());
        assert!(push_chunks(&mut detector, &vec![i16::MIN; SAMPLE_RATE], true).is_empty());

        for (seed, rms) in [(1, 80.0), (2, 600.0), (3, 6_000.0)] {
            let noise = broadband_noise(seed, SAMPLE_RATE * 2, rms);
            assert!(push_chunks(&mut detector, &noise, false).is_empty());
            assert!(push_chunks(&mut detector, &noise, true).is_empty());
        }

        let low_hum = tone(SAMPLE_RATE * 2, 150.0, 400.0);
        assert!(push_chunks(&mut detector, &low_hum, false).is_empty());

        let click = tone(CHUNK_100MS, 440.0, 10_000.0);
        let gap = vec![0i16; CHUNK_100MS];
        assert!(detector.push(&click, false).is_none());
        assert!(detector.push(&gap, false).is_none());
        assert!(detector.push(&click, false).is_none());
        assert!(detector.push(&gap, false).is_none());
        assert!(push_chunks(&mut detector, &vec![0i16; SAMPLE_RATE], false).is_empty());
    }

    #[test]
    fn emits_consecutive_idle_turns_with_voiced_and_tone_speech() {
        let mut detector = TurnDetector::default();
        let speech_a = tone(CHUNK_100MS * 4, 440.0, 6_500.0);
        let silence = vec![0i16; CHUNK_100MS * 8];

        assert!(push_chunks(&mut detector, &speech_a, false).is_empty());
        let events = push_chunks(&mut detector, &silence, false);
        assert_eq!(events.len(), 1);
        let TurnEvent::Speech(first) = &events[0] else {
            panic!("expected speech event");
        };
        assert!(first.len() >= CHUNK_100MS * 11);
        assert!(first.len() <= CHUNK_100MS * 12);
        assert_eq!(&first[..speech_a.len()], speech_a.as_slice());

        let speech_b = voiced(CHUNK_100MS * 4, 3_500.0);
        assert!(push_chunks(&mut detector, &speech_b, false).is_empty());
        let events = push_chunks(&mut detector, &silence, false);
        assert_eq!(events.len(), 1);
        let TurnEvent::Speech(second) = &events[0] else {
            panic!("expected second speech event");
        };
        assert_eq!(&second[..speech_b.len()], speech_b.as_slice());
    }

    #[test]
    fn exposes_speech_before_silence_ends_the_turn() {
        let mut detector = TurnDetector::default();
        let speech = tone(SAMPLE_RATE * 2, 440.0, 6_500.0);
        let mut first = None;
        for (index, chunk) in speech.chunks(CHUNK_100MS / 5).enumerate() {
            assert_eq!(detector.push(chunk, false), None);
            let captured = detector.speech();
            if captured.is_empty() {
                assert!(first.is_none());
            } else {
                first.get_or_insert(index);
                assert_eq!(captured, &speech[..captured.len()]);
            }
        }
        assert_eq!(first, Some(9));
        assert!(!detector.idle());
        assert_eq!(detector.speech(), speech);
        push_chunks(&mut detector, &vec![0i16; SAMPLE_RATE], false);
        assert!(detector.idle() && detector.speech().is_empty());
    }

    #[test]
    fn rejects_moderate_playback_bleed_and_short_bursts_while_busy() {
        let mut detector = TurnDetector::default();
        let bleed = tone(SAMPLE_RATE * 2, 440.0, 2_500.0);
        assert!(push_chunks(&mut detector, &bleed, true).is_empty());
        assert!(push_chunks(&mut detector, &vec![0i16; SAMPLE_RATE], true).is_empty());

        let short_burst = tone(CHUNK_100MS * 2, 440.0, 9_000.0);
        assert!(push_chunks(&mut detector, &short_burst, true).is_empty());
        assert!(push_chunks(&mut detector, &vec![0i16; SAMPLE_RATE], true).is_empty());

        let idle_speech = tone(CHUNK_100MS * 3, 440.0, 2_500.0);
        let silence = vec![0i16; CHUNK_100MS * 8];
        assert!(push_chunks(&mut detector, &idle_speech, false).is_empty());
        let events = push_chunks(&mut detector, &silence, false);
        assert_eq!(events.len(), 1);
        assert!(matches!(events[0], TurnEvent::Speech(_)));
    }

    #[test]
    fn barge_in_interrupts_once_and_preserves_speech_until_silence() {
        let mut detector = TurnDetector::default();
        let barge_part_1 = tone(CHUNK_100MS * 4, 440.0, 9_000.0);
        let barge_part_2 = tone(CHUNK_100MS * 3, 440.0, 6_000.0);
        let silence = vec![0i16; CHUNK_100MS * 8];

        let busy_events = push_chunks(&mut detector, &barge_part_1, true);
        assert_eq!(busy_events, vec![TurnEvent::Interrupt]);

        let continued_busy =
            push_chunks(&mut detector, &tone(CHUNK_100MS * 2, 440.0, 9_000.0), true);
        assert!(continued_busy.is_empty());

        assert!(push_chunks(&mut detector, &barge_part_2, false).is_empty());

        let end_events = push_chunks(&mut detector, &silence, false);
        assert_eq!(end_events.len(), 1);
        let TurnEvent::Speech(captured) = &end_events[0] else {
            panic!("expected speech event after barge-in silence");
        };
        let expected_speech = CHUNK_100MS * 9;
        assert!(captured.len() >= expected_speech + CHUNK_100MS * 7);
        assert_eq!(&captured[..barge_part_1.len()], barge_part_1.as_slice());
    }

    #[test]
    fn barge_in_flushes_on_silence_even_if_caller_stays_busy() {
        let mut detector = TurnDetector::default();
        let barge = tone(CHUNK_100MS * 4, 440.0, 9_000.0);
        let bleed = tone(CHUNK_100MS * 8, 440.0, 1_500.0);

        assert_eq!(
            push_chunks(&mut detector, &barge, true),
            vec![TurnEvent::Interrupt]
        );
        let events = push_chunks(&mut detector, &bleed, true);
        assert_eq!(events.len(), 1);
        assert!(matches!(&events[0], TurnEvent::Speech(samples) if samples.len() >= barge.len()));
    }

    #[test]
    fn bounds_utterances_and_handles_single_large_barge_in_push() {
        let mut detector = TurnDetector::default();
        let long_speech = tone(MAX_SAMPLES + CHUNK_100MS * 5, 440.0, 6_500.0);

        let mut events = push_chunks(&mut detector, &long_speech, false);
        assert_eq!(events.len(), 1);
        let TurnEvent::Speech(capped) = events.remove(0) else {
            panic!("expected capped speech event");
        };
        assert_eq!(capped.len(), MAX_SAMPLES);

        detector.reset();
        let single_barge_and_silence = tone(CHUNK_100MS * 5, 440.0, 9_000.0)
            .into_iter()
            .chain(vec![0i16; CHUNK_100MS * 9])
            .collect::<Vec<_>>();
        assert_eq!(
            detector.push(&single_barge_and_silence, true),
            Some(TurnEvent::Interrupt)
        );
        let Some(TurnEvent::Speech(after)) = detector.push(&[], false) else {
            panic!("expected queued speech after single-push barge-in");
        };
        assert_eq!(after.len(), CHUNK_100MS * 12);
    }

    #[test]
    fn handles_unaligned_chunks_and_clears_state_on_reset() {
        let mut detector = TurnDetector::default();
        let speech = tone(CHUNK_100MS * 3, 440.0, 6_500.0);
        for chunk in speech.chunks(53) {
            assert_eq!(detector.push(chunk, false), None);
        }
        detector.reset();
        assert!(push_chunks(&mut detector, &vec![0i16; SAMPLE_RATE], false).is_empty());

        for chunk in speech.chunks(53) {
            assert_eq!(detector.push(chunk, false), None);
        }
        let mut flushed = Vec::new();
        for chunk in vec![0i16; CHUNK_100MS * 9].chunks(71) {
            if let Some(event) = detector.push(chunk, false) {
                flushed.push(event);
            }
        }
        assert_eq!(flushed.len(), 1);
        let TurnEvent::Speech(samples) = &flushed[0] else {
            panic!("expected speech after unaligned chunks");
        };
        assert!(samples.len() <= MAX_SAMPLES);
        assert!(samples.len() >= CHUNK_100MS * 9);
    }

    #[test]
    fn adapts_to_raised_non_white_noise_floor_without_losing_real_speech() {
        let mut detector = TurnDetector::default();
        let base_hum = tone(SAMPLE_RATE * 2, 120.0, 800.0);
        assert!(push_chunks(&mut detector, &base_hum, false).is_empty());
        let raised_hum = tone(SAMPLE_RATE * 2, 120.0, 1_500.0);
        assert!(push_chunks(&mut detector, &raised_hum, false).is_empty());

        let loud_speech = tone(CHUNK_100MS * 4, 440.0, 9_000.0);
        let silence = vec![0i16; CHUNK_100MS * 8];
        assert!(push_chunks(&mut detector, &loud_speech, false).is_empty());
        let events = push_chunks(&mut detector, &silence, false);
        assert_eq!(events.len(), 1);
        assert!(matches!(events[0], TurnEvent::Speech(_)));
    }

    #[test]
    fn debug_formatting_never_exposes_raw_pcm_samples() {
        let mut detector = TurnDetector::default();
        let secret_samples = tone(CHUNK_100MS * 3, 440.0, 12_345.0);
        let _ = detector.push(&secret_samples, false);
        let marker = secret_samples[1].to_string();
        let detector_debug = format!("{detector:?}");
        assert!(!detector_debug.contains(&marker));
        assert!(detector_debug.contains("buffered_samples: 4800"));

        let event_debug = format!("{:?}", TurnEvent::Speech(secret_samples));
        assert!(event_debug.contains("4800"));
        assert!(!event_debug.contains(&marker));
    }

    #[test]
    fn holds_unvoiced_fricative_tail_once_speaking() {
        let mut detector = TurnDetector::default();
        let onset = tone(CHUNK_100MS * 3, 440.0, 6_500.0);
        let fricative = broadband_noise(7, CHUNK_100MS * 3, 1_200.0);
        let silence = vec![0i16; CHUNK_100MS * 8];

        assert!(push_chunks(&mut detector, &onset, false).is_empty());
        assert!(push_chunks(&mut detector, &fricative, false).is_empty());
        let events = push_chunks(&mut detector, &silence, false);
        assert_eq!(events.len(), 1);
        let TurnEvent::Speech(samples) = &events[0] else {
            panic!("expected speech including fricative tail");
        };
        assert!(samples.len() >= onset.len() + fricative.len() + CHUNK_100MS * 7);
    }
}
