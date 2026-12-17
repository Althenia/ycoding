use super::FRAME_SAMPLES;
use super::envelope::{Envelope, SpeechEnvelope};

const RATE: f64 = 48_000.0;

pub(super) struct Noise(pub(super) u64);

impl Noise {
    pub(super) fn sample(&mut self) -> f64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        ((self.0 >> 33) as f64 / (1u64 << 31) as f64) * 2.0 - 1.0
    }
}

pub(super) fn frames(
    count: usize,
    mut sample: impl FnMut(usize) -> f64,
) -> Vec<[i16; FRAME_SAMPLES]> {
    (0..count)
        .map(|frame| {
            let mut pcm = [0_i16; FRAME_SAMPLES];
            for (index, slot) in pcm.iter_mut().enumerate() {
                *slot = sample(frame * FRAME_SAMPLES + index).clamp(-32768.0, 32767.0) as i16;
            }
            pcm
        })
        .collect()
}

pub(super) fn voiced(at: usize, amplitude: f64) -> f64 {
    let t = at as f64 / RATE;
    (1..=20)
        .map(|harmonic| {
            let h = f64::from(harmonic);
            (2.0 * std::f64::consts::PI * 150.0 * h * t).sin() / h
        })
        .sum::<f64>()
        * amplitude
}

fn run(envelope: &mut SpeechEnvelope, audio: &[[i16; FRAME_SAMPLES]]) -> Vec<(usize, Envelope)> {
    audio
        .iter()
        .enumerate()
        .filter_map(
            |(index, frame)| match envelope.frame(frame, f32::NEG_INFINITY) {
                Envelope::Silence | Envelope::Speech => None,
                change => Some((index, change)),
            },
        )
        .collect()
}

#[test]
fn envelope_never_fires_on_steady_broadband_noise_at_any_level() {
    for (seed, rms) in [(1, 40.0), (2, 600.0), (3, 6000.0)] {
        let mut noise = Noise(seed);
        let audio = frames(400, |_| noise.sample() * rms * 3_f64.sqrt());
        let changes = run(&mut SpeechEnvelope::new(), &audio);
        assert!(changes.is_empty(), "rms {rms}: {changes:?}");
    }
}

#[test]
fn envelope_never_fires_on_out_of_band_rumble() {
    let audio: Vec<_> = frames(50, |_| 0.0)
        .into_iter()
        .chain(frames(200, |at| {
            (2.0 * std::f64::consts::PI * 60.0 * at as f64 / RATE).sin() * 12000.0
        }))
        .collect();
    assert!(run(&mut SpeechEnvelope::new(), &audio).is_empty());
}

#[test]
fn envelope_detects_voiced_speech_over_noise_within_three_frames_and_releases() {
    let mut noise = Noise(9);
    let audio = frames(260, |at| {
        let frame = at / FRAME_SAMPLES;
        let speech = if (100..160).contains(&frame) {
            voiced(at, 3000.0)
        } else {
            0.0
        };
        noise.sample() * 900.0 + speech
    });
    let changes = run(&mut SpeechEnvelope::new(), &audio);
    assert_eq!(changes.len(), 2, "{changes:?}");
    assert_eq!(changes[0].1, Envelope::Onset);
    assert!((100..=102).contains(&changes[0].0), "{changes:?}");
    assert_eq!(changes[1].1, Envelope::Release);
    assert!((160..=195).contains(&changes[1].0), "{changes:?}");
}

#[test]
fn envelope_adapts_to_a_raised_noise_floor_after_one_onset() {
    let mut noise = Noise(4);
    let audio = frames(1200, |at| {
        let level = if at / FRAME_SAMPLES < 100 {
            100.0
        } else {
            3000.0
        };
        noise.sample() * level
    });
    let changes = run(&mut SpeechEnvelope::new(), &audio);
    assert!(changes.len() <= 2, "{changes:?}");
    assert!(changes.iter().all(|(frame, _)| *frame < 800), "{changes:?}");
    let mut quiet = Noise(5);
    let tail = frames(200, |_| quiet.sample() * 3000.0);
    let mut settled = SpeechEnvelope::new();
    run(&mut settled, &audio);
    assert!(run(&mut settled, &tail).is_empty());
}

fn hiss(noise: &mut Noise, history: &mut [f64; 3]) -> f64 {
    let white = noise.sample();
    let high = white - 3.0 * history[0] + 3.0 * history[1] - history[2];
    *history = [white, history[0], history[1]];
    high
}

#[test]
fn envelope_detects_an_unvoiced_fricative_onset_over_noise_within_three_frames() {
    let mut noise = Noise(11);
    let mut fricative = Noise(12);
    let mut history = [0.0; 3];
    let audio = frames(200, |at| {
        let s = hiss(&mut fricative, &mut history) * 3000.0;
        let frame = at / FRAME_SAMPLES;
        noise.sample() * 100.0 + if (100..115).contains(&frame) { s } else { 0.0 }
    });
    let changes = run(&mut SpeechEnvelope::new(), &audio);
    assert_eq!(
        changes.first().map(|change| change.1),
        Some(Envelope::Onset),
        "{changes:?}"
    );
    assert!((100..=102).contains(&changes[0].0), "{changes:?}");
}

#[test]
fn envelope_never_fires_on_short_high_frequency_clicks() {
    let mut noise = Noise(13);
    let mut click = Noise(14);
    let mut history = [0.0; 3];
    let audio = frames(400, |at| {
        let s = hiss(&mut click, &mut history) * 4000.0;
        let frame = at / FRAME_SAMPLES;
        noise.sample() * 300.0
            + if frame >= 50 && frame % 20 < 2 {
                s
            } else {
                0.0
            }
    });
    assert!(run(&mut SpeechEnvelope::new(), &audio).is_empty());
}
