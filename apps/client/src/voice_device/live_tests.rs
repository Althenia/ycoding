use super::envelope_tests::{Noise, voiced};
use super::live::*;
use super::{Device, FRAME_SAMPLES};
use std::{
    collections::VecDeque,
    sync::atomic::{AtomicUsize, Ordering},
};

#[derive(Default)]
struct Speaker {
    mic: VecDeque<[i16; FRAME_SAMPLES]>,
    queued: usize,
    output: Vec<i16>,
    played: u64,
    interrupted: usize,
    cut_at: Option<std::time::Instant>,
    cuts: Vec<std::time::Instant>,
    played_after_cut: usize,
}

impl Device for Speaker {
    fn mute(&mut self, _muted: bool) {
        self.mic.clear();
    }

    fn read(&mut self) -> Option<[i16; FRAME_SAMPLES]> {
        self.mic.pop_front()
    }

    fn play(&mut self, samples: &[i16]) -> bool {
        self.output.extend_from_slice(samples);
        self.queued += 1;
        self.played_after_cut += usize::from(self.cut_at.is_some());
        true
    }

    fn played(&self) -> u64 {
        self.played
    }

    fn interrupt(&mut self) -> u64 {
        self.interrupted += 1;
        self.cut_at.get_or_insert_with(std::time::Instant::now);
        self.cuts.push(std::time::Instant::now());
        self.queued = 0;
        std::mem::take(&mut self.played)
    }

    fn running(&self) -> bool {
        true
    }
}

#[derive(Default)]
struct Script {
    heard: usize,
    hypotheses: VecDeque<(usize, &'static str, bool)>,
}

impl Recognizer for Script {
    fn accept(&mut self, _pcm: &[i16; FRAME_SAMPLES]) -> Result<(), String> {
        self.heard += 1;
        Ok(())
    }

    fn poll(&mut self) -> Result<Option<Hypothesis>, String> {
        if self
            .hypotheses
            .front()
            .is_none_or(|(after, ..)| *after > self.heard)
        {
            return Ok(None);
        }
        let (_, text, stable) = self.hypotheses.pop_front().unwrap();
        Ok(Some(Hypothesis {
            text: text.into(),
            stable,
        }))
    }
}

#[derive(Default)]
struct Voice {
    spoken: Vec<String>,
    frames: usize,
    cancelled: usize,
}

impl Synth for Voice {
    fn speak(&mut self, text: &str) -> Result<(), String> {
        self.spoken.push(text.into());
        self.frames += 4;
        Ok(())
    }

    fn read(&mut self, frame: &mut [i16; FRAME_SAMPLES]) -> Rendered {
        if self.frames == 0 {
            return Rendered::Done;
        }
        self.frames -= 1;
        *frame = [100; FRAME_SAMPLES];
        Rendered::Frame
    }

    fn cancel(&mut self) {
        self.cancelled += 1;
        self.frames = 0;
    }
}

#[derive(Default)]
struct Authority {
    inhibited: AtomicUsize,
    stopped: AtomicUsize,
}

impl LiveControl for Authority {
    fn inhibit(&self) {
        self.inhibited.fetch_add(1, Ordering::SeqCst);
    }

    fn stop_control(&self) {
        self.stopped.fetch_add(1, Ordering::SeqCst);
    }
}

impl Authority {
    fn counts(&self) -> (usize, usize) {
        (
            self.inhibited.load(Ordering::SeqCst),
            self.stopped.load(Ordering::SeqCst),
        )
    }
}

struct Rig {
    device: Speaker,
    script: Script,
    voice: Option<Voice>,
    authority: Authority,
    listener: Listener,
    events: Vec<LiveVoiceEvent>,
    noise: Noise,
    at: usize,
}

impl Rig {
    fn new(hypotheses: &[(usize, &'static str, bool)]) -> Self {
        let mut rig = Self {
            device: Speaker::default(),
            script: Script::default(),
            voice: Some(Voice::default()),
            authority: Authority::default(),
            listener: Listener::new(&["stop control".to_owned()]),
            events: Vec::new(),
            noise: Noise(7),
            at: 0,
        };
        rig.hear(30, 10);
        rig.script = Script {
            heard: 0,
            hypotheses: hypotheses.iter().copied().collect(),
        };
        rig.events.clear();
        rig
    }

    fn hear(&mut self, level: i16, frames: usize) {
        for _ in 0..frames {
            let mut frame = [0_i16; FRAME_SAMPLES];
            for slot in &mut frame {
                let speech = if level >= 1000 {
                    voiced(self.at, f64::from(level))
                } else {
                    0.0
                };
                *slot = (self.noise.sample() * 30.0 + speech) as i16;
                self.at += 1;
            }
            self.device.mic.push_back(frame);
            self.tick();
        }
    }

    fn tick(&mut self) {
        let events = &mut self.events;
        self.listener
            .tick(
                &mut self.device,
                &mut self.script,
                &mut self.voice,
                &self.authority,
                &mut |event| {
                    events.push(event);
                    Ok(())
                },
            )
            .unwrap();
    }

    fn say(&mut self, text: &str) {
        self.listener.say(&mut self.voice, text).unwrap();
        self.tick();
    }

    fn instructions(&self) -> Vec<&str> {
        self.events
            .iter()
            .filter_map(|event| match event {
                LiveVoiceEvent::Instruction { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect()
    }
}

#[test]
fn live_onset_cuts_own_playback_and_inhibits_the_next_input_within_three_frames() {
    let mut rig = Rig::new(&[]);
    rig.say("The parallel jobs slider is highlighted.");
    assert_eq!(rig.device.queued, 4);
    assert!(rig.events.contains(&LiveVoiceEvent::Speaking));
    rig.hear(4000, 2);
    assert_eq!(
        (rig.device.interrupted, rig.authority.counts()),
        (0, (0, 0))
    );
    rig.hear(4000, 1);
    assert_eq!(rig.device.interrupted, 1);
    assert_eq!(rig.voice.as_ref().unwrap().cancelled, 1);
    assert_eq!(rig.authority.counts(), (1, 0));
    for expected in [LiveVoiceEvent::Onset, LiveVoiceEvent::AudioClear] {
        assert_eq!(
            rig.events
                .iter()
                .filter(|event| **event == expected)
                .count(),
            1,
            "{expected:?}"
        );
    }
    rig.hear(4000, 10);
    assert_eq!(rig.authority.counts(), (1, 0));
    assert_eq!(rig.events.last(), Some(&LiveVoiceEvent::Listening));
}

#[test]
fn live_revisable_text_is_display_only_until_the_recognizer_marks_it_stable() {
    let mut rig = Rig::new(&[
        (1, "actually just", false),
        (2, "actually just", false),
        (3, "actually just show me", false),
        (4, "Actually, just show me where it is.", true),
    ]);
    rig.hear(30, 3);
    assert_eq!(
        rig.events,
        vec![
            LiveVoiceEvent::Partial {
                utterance: 0,
                text: "actually just".into()
            },
            LiveVoiceEvent::Partial {
                utterance: 0,
                text: "actually just show me".into()
            },
        ]
    );
    assert!(rig.instructions().is_empty());
    rig.hear(30, 1);
    assert_eq!(rig.instructions(), ["Actually, just show me where it is."]);
    assert_eq!(rig.authority.counts(), (0, 0));
}

#[test]
fn live_stop_phrase_stops_control_locally_and_never_becomes_an_instruction() {
    let mut rig = Rig::new(&[
        (1, "please stop", false),
        (2, "please stop control", false),
        (3, "please stop control now", false),
        (4, "please stop control now", true),
        (5, "show me the slider", true),
    ]);
    rig.say("Changing the slider now.");
    rig.hear(30, 1);
    assert_eq!(rig.authority.counts(), (0, 0));
    rig.hear(30, 1);
    assert_eq!(rig.authority.counts(), (0, 1));
    assert_eq!(rig.device.interrupted, 1);
    assert!(rig.events.contains(&LiveVoiceEvent::StopPhrase));
    rig.hear(30, 3);
    assert_eq!(rig.authority.counts(), (0, 1));
    assert_eq!(rig.instructions(), ["show me the slider"]);
}

#[test]
fn live_own_synthesized_voice_is_not_an_instruction_but_user_speech_is() {
    let mut rig = Rig::new(&[
        (1, "the parallel jobs", false),
        (
            2,
            "The parallel jobs slider is highlighted, stop control",
            true,
        ),
        (40, "the parallel jobs slider", true),
        (130, "the parallel jobs slider is highlighted", true),
    ]);
    rig.say("The parallel jobs slider is highlighted, stop control");
    rig.hear(30, 2);
    assert!(
        rig.events
            .iter()
            .all(|event| !matches!(event, LiveVoiceEvent::Partial { .. }))
    );
    assert!(rig.instructions().is_empty());
    assert_eq!(rig.authority.counts(), (0, 0));
    rig.hear(4000, 38);
    assert_eq!(rig.instructions(), ["the parallel jobs slider"]);
    rig.hear(30, 140);
    assert_eq!(
        rig.instructions(),
        [
            "the parallel jobs slider",
            "the parallel jobs slider is highlighted"
        ]
    );
}

#[test]
fn live_echo_utterance_that_finalizes_after_playback_is_still_own_voice() {
    let mut rig = Rig::new(&[
        (1, "S", false),
        (2, "S CON", false),
        (3, "S CONTROL", false),
        (150, "S CONTROL IS ALWAYS AVAILABLE", true),
        (180, "show me where it is", true),
    ]);
    rig.say("Stop control is always available.");
    rig.hear(30, 4);
    rig.device.played = 4 * FRAME_SAMPLES as u64;
    rig.hear(30, 196);
    assert!(
        rig.events
            .iter()
            .all(|event| !matches!(event, LiveVoiceEvent::Partial { .. }))
    );
    assert_eq!(rig.instructions(), ["show me where it is"]);
    assert_eq!(rig.authority.counts(), (0, 0));
}

#[test]
fn live_silent_output_never_synthesizes_and_echo_rules_do_not_apply() {
    let mut rig = Rig::new(&[(1, "the parallel jobs slider", true)]);
    rig.voice = None;
    rig.say("the parallel jobs slider");
    assert_eq!(rig.device.queued, 0);
    rig.hear(30, 1);
    assert_eq!(rig.instructions(), ["the parallel jobs slider"]);
}

#[compio::test]
async fn live_end_voice_closes_audio_without_touching_the_task() {
    let (commands, input) = async_channel::bounded(8);
    let (end, ended) = async_channel::bounded::<()>(1);
    let (events, updates) = async_channel::bounded(64);
    let authority = Authority::default();
    let mut device = Speaker::default();
    let mut script = Script::default();
    let mut voice = Some(Voice::default());
    let (result, ()) = futures_util::join!(
        run(
            &mut device,
            &mut script,
            &mut voice,
            &authority,
            &[],
            input,
            &ended,
            &events
        ),
        async {
            assert_eq!(updates.recv().await.unwrap(), LiveVoiceEvent::Listening);
            commands
                .send(LiveCommand::Say("Working on it.".into()))
                .await
                .unwrap();
            assert_eq!(updates.recv().await.unwrap(), LiveVoiceEvent::Speaking);
            commands.send(LiveCommand::Mute(true)).await.unwrap();
            assert_eq!(updates.recv().await.unwrap(), LiveVoiceEvent::Muted);
            commands
                .send(LiveCommand::Speak {
                    text: "Tests are running.".into(),
                    generation: "gen_live".into(),
                    intent: 1,
                })
                .await
                .unwrap();
            commands.send(LiveCommand::Mute(false)).await.unwrap();
            assert_eq!(updates.recv().await.unwrap(), LiveVoiceEvent::Speaking);
            end.close();
        }
    );
    assert_eq!(result, Ok(()));
    let voice = voice.unwrap();
    assert_eq!(voice.spoken, ["Working on it.", "Tests are running."]);
    assert_eq!(voice.cancelled, 1);
    assert_eq!(device.interrupted, 1);
    assert_eq!(authority.counts(), (0, 0));
}

#[test]
fn live_microphone_denial_fails_voice_only() {
    let authority = Authority::default();
    let (events, updates) = async_channel::bounded(8);
    finish(Err(super::MICROPHONE_DENIED.into()), &events);
    assert_eq!(
        updates.try_recv().unwrap(),
        LiveVoiceEvent::Failed(super::MICROPHONE_DENIED.into())
    );
    authority.stop_control();
    assert_eq!(authority.counts(), (0, 1));
}

#[test]
fn live_sherpa_model_discovery_names_the_missing_file() {
    let dir = tempfile::tempdir().unwrap();
    let error = sherpa_model(dir.path()).unwrap_err();
    assert!(error.contains("tokens.txt"), "{error}");
    for name in [
        "tokens.txt",
        "encoder-epoch-99-avg-1.onnx",
        "encoder-epoch-99-avg-1.int8.onnx",
        "decoder-epoch-99-avg-1.onnx",
    ] {
        std::fs::write(dir.path().join(name), b"").unwrap();
    }
    let error = sherpa_model(dir.path()).unwrap_err();
    assert!(error.contains("joiner"), "{error}");
    std::fs::write(dir.path().join("joiner-epoch-99-avg-1.onnx"), b"").unwrap();
    let model = sherpa_model(dir.path()).unwrap();
    assert_eq!(model.tokens, dir.path().join("tokens.txt"));
    assert_eq!(
        model.encoder,
        dir.path().join("encoder-epoch-99-avg-1.int8.onnx")
    );
    assert_eq!(
        model.decoder,
        dir.path().join("decoder-epoch-99-avg-1.onnx")
    );
    assert_eq!(model.joiner, dir.path().join("joiner-epoch-99-avg-1.onnx"));
}

struct Mute;

impl Synth for Mute {
    fn speak(&mut self, _text: &str) -> Result<(), String> {
        Ok(())
    }

    fn read(&mut self, _frame: &mut [i16; FRAME_SAMPLES]) -> Rendered {
        Rendered::Stalled
    }

    fn cancel(&mut self) {}
}

#[test]
fn live_voice_that_never_renders_fails_with_a_named_remedy() {
    let mut listener = Listener::new(&[]);
    let mut voice = Some(Mute);
    listener.say(&mut voice, "hello").unwrap();
    let error = listener
        .tick(
            &mut Speaker::default(),
            &mut Script::default(),
            &mut voice,
            &Authority::default(),
            &mut |_| Ok(()),
        )
        .unwrap_err();
    assert!(error.contains("choose silent output"), "{error}");
}

struct Tone {
    at: usize,
}

impl Synth for Tone {
    fn speak(&mut self, _text: &str) -> Result<(), String> {
        Ok(())
    }

    fn read(&mut self, frame: &mut [i16; FRAME_SAMPLES]) -> Rendered {
        for slot in frame.iter_mut() {
            *slot = voiced(self.at, 8000.0) as i16;
            self.at += 1;
        }
        Rendered::Frame
    }

    fn cancel(&mut self) {}
}

#[test]
fn live_residual_echo_of_the_reply_does_not_barge_in_but_the_user_does() {
    let mut listener = Listener::new(&[]);
    let mut device = Speaker::default();
    let mut voice = Some(Tone { at: 0 });
    let authority = Authority::default();
    let mut noise = Noise(3);
    let mut heard = 0;
    let mut feed =
        |listener: &mut Listener, device: &mut Speaker, voice: &mut Option<Tone>, user: f64| {
            let start = device.played as usize;
            let mut frame = [0_i16; FRAME_SAMPLES];
            for (index, slot) in frame.iter_mut().enumerate() {
                let echo = device
                    .output
                    .get(start + index)
                    .map_or(0.0, |s| f64::from(*s) / 30.0);
                let speech = voiced(heard * 7 / 5, user);
                *slot = (echo + speech + noise.sample() * 30.0) as i16;
                heard += 1;
            }
            device.played += FRAME_SAMPLES as u64;
            device.mic.push_back(frame);
            listener
                .tick(
                    device,
                    &mut Script::default(),
                    voice,
                    &authority,
                    &mut |_| Ok(()),
                )
                .unwrap();
        };
    for _ in 0..10 {
        feed(&mut listener, &mut device, &mut None, 0.0);
    }
    listener.say(&mut voice, "reply").unwrap();
    for _ in 0..100 {
        feed(&mut listener, &mut device, &mut voice, 0.0);
    }
    assert_eq!((device.interrupted, authority.counts()), (0, (0, 0)));
    for _ in 0..3 {
        feed(&mut listener, &mut device, &mut voice, 5000.0);
    }
    assert_eq!((device.interrupted, authority.counts()), (1, (1, 0)));
}

#[test]
fn live_onset_to_silence_takes_three_10_ms_frames_and_never_inhibits_twice() {
    let mut cut_frames = Vec::new();
    let mut ticks = Vec::new();
    for _ in 0..200 {
        let mut rig = Rig::new(&[]);
        rig.say("Working on the parallel jobs slider.");
        rig.hear(30, 5);
        let mut frames = 0;
        while rig.device.interrupted == 0 {
            let started = std::time::Instant::now();
            rig.hear(5000, 1);
            ticks.push(started.elapsed());
            frames += 1;
            assert!(frames <= 3, "no cut after {frames} speech frames");
        }
        cut_frames.push(frames);
        rig.hear(5000, 20);
        assert_eq!(rig.authority.counts(), (1, 0));
        assert_eq!(rig.device.queued, 0);
    }
    ticks.sort();
    let p95 = ticks[ticks.len() * 95 / 100 - 1];
    let audio_ms = 10 * cut_frames.iter().max().unwrap();
    println!(
        "onset_to_playback_cut audio={audio_ms} ms tick_p50={:?} tick_p95={p95:?} n={}",
        ticks[ticks.len() / 2],
        cut_frames.len()
    );
    assert_eq!(audio_ms, 30);
    assert!(audio_ms as u128 + p95.as_millis() < 100);
}

#[test]
fn live_onset_to_playback_suppression_is_measured_over_100_paced_onsets() {
    use std::time::{Duration, Instant};
    const ONSETS: usize = 100;
    const FRAME: Duration = Duration::from_millis(10);
    let mut decisive = Vec::new();
    let mut from_onset = Vec::new();
    let mut wall = Vec::new();
    for onset in 0..ONSETS {
        let mut rig = Rig::new(&[]);
        rig.say("Working on the parallel jobs slider.");
        assert_eq!(rig.device.queued, 4, "onset {onset}: reply is playing");
        rig.hear(30, 5);
        assert_eq!(rig.device.interrupted, 0, "onset {onset}: quiet room");
        let first_speech_frame = Instant::now();
        let mut compute = Duration::ZERO;
        let mut last = Duration::ZERO;
        let mut frames = 0;
        while rig.device.interrupted == 0 {
            frames += 1;
            assert!(
                frames <= 3,
                "onset {onset}: no cut after {frames} speech frames"
            );
            std::thread::sleep(
                (first_speech_frame + FRAME * frames).saturating_duration_since(Instant::now()),
            );
            let started = Instant::now();
            rig.hear(5000, 1);
            last = started.elapsed();
            compute += last;
        }
        assert_eq!(
            (frames, rig.authority.counts()),
            (3, (1, 0)),
            "onset {onset}"
        );
        decisive.push(last);
        from_onset.push(FRAME * frames + compute);
        wall.push(
            rig.device
                .cut_at
                .expect("playback was never cut")
                .duration_since(first_speech_frame),
        );

        assert_eq!(rig.device.interrupted, 1, "onset {onset}");
        assert_eq!(rig.device.queued, 0, "onset {onset}: device queue drained");
        assert_eq!(
            rig.voice.as_ref().unwrap().cancelled,
            1,
            "onset {onset}: synthesizer cancelled"
        );
        assert_eq!(
            rig.voice.as_ref().unwrap().frames,
            0,
            "onset {onset}: no rendered speech left"
        );
        for expected in [LiveVoiceEvent::Onset, LiveVoiceEvent::AudioClear] {
            assert_eq!(
                rig.events
                    .iter()
                    .filter(|event| **event == expected)
                    .count(),
                1,
                "onset {onset}: {expected:?} reported once"
            );
        }

        let output = rig.device.output.len();
        let spoken = rig.voice.as_ref().unwrap().spoken.len();
        rig.hear(5000, 30);
        rig.hear(30, 30);
        assert_eq!(
            rig.device.output.len(),
            output,
            "onset {onset}: stale playback reached the device after the cut"
        );
        assert_eq!(rig.device.played_after_cut, 0, "onset {onset}");
        assert_eq!(rig.device.queued, 0, "onset {onset}");
        assert_eq!(rig.device.interrupted, 1, "onset {onset}: cut twice");
        assert_eq!(rig.voice.as_ref().unwrap().spoken.len(), spoken);
        assert_eq!(
            rig.authority.counts(),
            (1, 0),
            "onset {onset}: inhibited twice"
        );
    }
    let percentile = |values: &mut Vec<Duration>, per_cent: usize| {
        values.sort();
        values[(values.len() * per_cent).div_ceil(100) - 1]
    };
    for (name, values) in [
        ("decisive_frame_to_cut", &mut decisive),
        ("onset_to_cut_with_3_frames", &mut from_onset),
        ("onset_to_device_cut_wall_clock", &mut wall),
    ] {
        println!(
            "{name} n={} p50={:?} p95={:?} p99={:?} max={:?}",
            values.len(),
            percentile(values, 50),
            percentile(values, 95),
            percentile(values, 99),
            values.last().unwrap()
        );
    }
    assert!(
        percentile(&mut wall, 50) >= FRAME * 3,
        "a cut before the three-frame decision is not an onset: {:?}",
        percentile(&mut wall, 50)
    );
    assert!(percentile(&mut from_onset, 95) < Duration::from_millis(100));
    assert!(
        percentile(&mut wall, 95) < Duration::from_millis(100),
        "onset to suppression p95 {:?}",
        percentile(&mut wall, 95)
    );
}

const PACED_FRAME: std::time::Duration = std::time::Duration::from_millis(10);

struct PacedOnset {
    started: std::time::Instant,
    frames: u32,
    compute: std::time::Duration,
}

fn paced_onset(rig: &mut Rig, label: &str) -> PacedOnset {
    use std::time::{Duration, Instant};
    let cuts = rig.device.cuts.len();
    let started = Instant::now();
    let mut compute = Duration::ZERO;
    let mut frames = 0;
    while rig.device.cuts.len() == cuts {
        frames += 1;
        assert!(frames <= 3, "{label}: no cut after {frames} speech frames");
        std::thread::sleep(
            (started + PACED_FRAME * frames).saturating_duration_since(Instant::now()),
        );
        let tick = Instant::now();
        rig.hear(5000, 1);
        compute += tick.elapsed();
    }
    PacedOnset {
        started,
        frames,
        compute,
    }
}

#[test]
fn live_failed_onsets_and_a_re_enabled_voice_are_suppressed_in_three_frames_over_100_trials() {
    use std::time::Duration;
    const TRIALS: usize = 100;
    let mut series: [(&str, Vec<Duration>, Vec<Duration>); 2] = [
        ("onset_after_a_failed_onset", Vec::new(), Vec::new()),
        ("onset_after_re_enable", Vec::new(), Vec::new()),
    ];
    for trial in 0..TRIALS {
        let mut rig = Rig::new(&[]);
        rig.say("Working on the parallel jobs slider.");
        assert_eq!(rig.device.queued, 4, "trial {trial}: reply is playing");
        rig.hear(30, 5);
        rig.hear(5000, 1 + trial % 2);
        rig.hear(30, 5);
        assert_eq!(
            (
                rig.device.interrupted,
                rig.device.queued,
                rig.authority.counts()
            ),
            (0, 4, (0, 0)),
            "trial {trial}: a failed onset cut the reply or inhibited control"
        );
        assert!(
            !rig.events.contains(&LiveVoiceEvent::Onset),
            "trial {trial}: a failed onset was reported as an onset"
        );

        let first = paced_onset(
            &mut rig,
            &format!("trial {trial} onset after a failed onset"),
        );
        assert_eq!(first.frames, 3, "trial {trial}: first onset");
        assert_eq!(
            (
                rig.device.interrupted,
                rig.device.queued,
                rig.authority.counts()
            ),
            (1, 0, (1, 0)),
            "trial {trial}: first onset"
        );
        series[0]
            .1
            .push(rig.device.cuts[0].duration_since(first.started));
        series[0].2.push(PACED_FRAME * first.frames + first.compute);

        rig.hear(30, 40);
        let heard = rig.device.output.len();
        rig.say("Back on the parallel jobs slider.");
        assert_eq!(
            rig.device.queued, 4,
            "trial {trial}: the re-enabled reply is playing"
        );
        rig.hear(30, 5);
        assert_eq!(
            rig.device.interrupted, 1,
            "trial {trial}: quiet cut the re-enabled reply"
        );

        let second = paced_onset(&mut rig, &format!("trial {trial} onset after re-enable"));
        assert_eq!(second.frames, 3, "trial {trial}: second onset");
        assert_eq!(
            (
                rig.device.interrupted,
                rig.device.queued,
                rig.authority.counts()
            ),
            (2, 0, (2, 0)),
            "trial {trial}: second onset"
        );
        assert_eq!(rig.voice.as_ref().unwrap().cancelled, 2, "trial {trial}");
        series[1]
            .1
            .push(rig.device.cuts[1].duration_since(second.started));
        series[1]
            .2
            .push(PACED_FRAME * second.frames + second.compute);

        let output = rig.device.output.len();
        assert!(
            output > heard,
            "trial {trial}: re-enabled reply never played"
        );
        rig.hear(5000, 30);
        rig.hear(30, 30);
        assert_eq!(
            rig.device.output.len(),
            output,
            "trial {trial}: stale playback reached the device after the second cut"
        );
        assert_eq!(
            (rig.device.interrupted, rig.authority.counts()),
            (2, (2, 0)),
            "trial {trial}: cut or inhibited twice for one onset"
        );
    }
    let percentile = |values: &mut Vec<Duration>, per_cent: usize| {
        values.sort();
        values[(values.len() * per_cent).div_ceil(100) - 1]
    };
    for (name, wall, from_onset) in &mut series {
        for (kind, values) in [
            ("wall_clock", &mut *wall),
            ("three_frames_plus_compute", &mut *from_onset),
        ] {
            println!(
                "{name} {kind} n={} p50={:?} p95={:?} p99={:?} max={:?}",
                values.len(),
                percentile(values, 50),
                percentile(values, 95),
                percentile(values, 99),
                values.last().unwrap()
            );
            assert!(
                percentile(values, 95) < Duration::from_millis(100),
                "{name} {kind} p95 {:?}",
                percentile(values, 95)
            );
        }
        assert!(
            percentile(wall, 50) >= PACED_FRAME * 3,
            "{name}: a cut before the three-frame decision is not an onset"
        );
    }
}

#[cfg(target_os = "macos")]
pub(super) mod microphone {
    use super::*;
    use crate::voice_device::LiveVoice;
    use std::{
        cell::Cell,
        sync::{Arc, Mutex, atomic::AtomicI32},
    };

    thread_local! {
        pub(in crate::voice_device) static NEXT: Cell<Option<Arc<Input>>> = const { Cell::new(None) };
    }

    #[derive(Default)]
    pub(in crate::voice_device) struct Input {
        access: AtomicI32,
        after_recognition: i32,
        calls: Mutex<Vec<&'static str>>,
    }

    impl Input {
        pub(in crate::voice_device) fn recognize(&self, settings: &LiveVoiceSettings, rate: u16) {
            assert_eq!(settings.input, SpeechInput::System);
            assert_eq!(settings.output, SpeechOutput::Silent);
            assert_eq!(rate, 105);
            self.calls.lock().unwrap().push("recognize");
            self.access.store(self.after_recognition, Ordering::Release);
        }

        pub(in crate::voice_device) fn status(&self) -> i32 {
            self.calls.lock().unwrap().push("read");
            self.access.load(Ordering::Acquire)
        }

        pub(in crate::voice_device) fn request(&self) {
            self.calls.lock().unwrap().push("request");
            self.access.store(1, Ordering::Release);
        }

        pub(in crate::voice_device) fn open(&self) {
            self.calls.lock().unwrap().push("open");
        }
    }

    fn exercise(after_recognition: i32, manual: bool) -> (LiveVoiceEvent, Vec<&'static str>) {
        let input = Arc::new(Input {
            access: AtomicI32::new(1),
            after_recognition,
            ..Default::default()
        });
        assert_eq!(input.status(), 1, "synthetic preflight");
        NEXT.set(Some(input.clone()));
        let settings = LiveVoiceSettings {
            input: SpeechInput::System,
            output: SpeechOutput::Silent,
            language: "en-US".into(),
            stop_phrases: vec!["stop control".into()],
        };
        let authority = Arc::new(Authority::default());
        let voice = if manual {
            LiveVoice::start_at_rate(settings, 105, authority.clone())
        } else {
            LiveVoice::start_granted_at_rate(settings, 105, authority.clone())
        }
        .unwrap();
        let events = voice.events();
        let event = events.recv_blocking().unwrap();
        assert!(events.recv_blocking().is_err(), "no second capture attempt");
        assert_eq!(authority.counts(), (0, 0));
        let calls = input.calls.lock().unwrap().clone();
        (event, calls)
    }

    #[test]
    fn background_voice_never_prompts_when_access_becomes_undetermined_before_open() {
        let (event, calls) = exercise(0, false);
        assert_eq!(
            calls,
            ["read", "recognize", "read"],
            "a background press cannot request access or open a device"
        );
        assert!(matches!(event, LiveVoiceEvent::Failed(message) if message.contains("Microphone")));
    }

    #[test]
    fn background_voice_refuses_revocation_and_opens_only_with_existing_access() {
        let (event, calls) = exercise(-1, false);
        assert!(matches!(event, LiveVoiceEvent::Failed(message) if message.contains("Microphone")));
        assert_eq!(calls, ["read", "recognize", "read"]);
        let (event, calls) = exercise(1, false);
        assert_eq!(event, LiveVoiceEvent::Ended);
        assert_eq!(calls, ["read", "recognize", "read", "open"]);
    }

    #[test]
    fn manual_live_voice_can_still_request_access_once() {
        let (event, calls) = exercise(0, true);
        assert_eq!(event, LiveVoiceEvent::Ended);
        assert_eq!(
            calls,
            ["read", "recognize", "read", "request", "read", "open"]
        );
    }
}

#[cfg(target_os = "macos")]
#[test]
fn live_voice_start_reports_a_missing_local_model_through_events_and_stops() {
    let model = tempfile::tempdir().unwrap();
    let voice = super::LiveVoice::start(
        LiveVoiceSettings {
            input: SpeechInput::Local {
                model: model.path().into(),
            },
            output: SpeechOutput::Silent,
            language: "en-US".into(),
            stop_phrases: vec!["stop control".into()],
        },
        std::sync::Arc::new(Authority::default()),
    )
    .unwrap();
    let event = voice.events().recv_blocking().unwrap();
    assert!(
        matches!(&event, LiveVoiceEvent::Failed(reason) if reason.contains("tokens.txt") && reason.contains("live_control.speech.local_model")),
        "{event:?}"
    );
    voice.stop();
    assert!(voice.events().recv_blocking().is_err());
}

#[cfg(target_os = "macos")]
mod native {
    use super::*;
    use crate::voice_device::speech::{Apple, Sherpa};
    use std::{path::PathBuf, process::Command, time::Instant};

    const REQUEST: &str = "Find the build settings and show me where to change the parallel jobs.";

    fn spoken(text: &str) -> Vec<i16> {
        let dir = tempfile::tempdir().unwrap();
        let aiff = dir.path().join("speech.aiff");
        let wav = dir.path().join("speech.wav");
        assert!(
            Command::new("say")
                .arg("-o")
                .arg(&aiff)
                .arg(text)
                .status()
                .unwrap()
                .success()
        );
        assert!(
            Command::new("afconvert")
                .args(["-f", "WAVE", "-d", "LEI16@48000", "-c", "1"])
                .arg(&aiff)
                .arg(&wav)
                .status()
                .unwrap()
                .success()
        );
        let bytes = std::fs::read(&wav).unwrap();
        let mut offset = 12;
        loop {
            let size =
                u32::from_le_bytes(bytes[offset + 4..offset + 8].try_into().unwrap()) as usize;
            if &bytes[offset..offset + 4] == b"data" {
                return bytes[offset + 8..offset + 8 + size]
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|pair| i16::from_le_bytes(*pair))
                    .collect();
            }
            offset += 8 + size + size % 2;
        }
    }

    fn frames(samples: &[i16], scale: i32) -> Vec<[i16; FRAME_SAMPLES]> {
        let mut frames: Vec<[i16; FRAME_SAMPLES]> = samples
            .chunks(FRAME_SAMPLES)
            .map(|chunk| {
                let mut frame = [0; FRAME_SAMPLES];
                for (slot, sample) in frame.iter_mut().zip(chunk) {
                    *slot = (i32::from(*sample) / scale) as i16;
                }
                frame
            })
            .collect();
        frames.extend(std::iter::repeat_n([0; FRAME_SAMPLES], 250));
        frames
    }

    fn sherpa() -> Option<Sherpa> {
        let library = PathBuf::from(std::env::var_os("YCODING_TEST_SHERPA_LIBRARY")?);
        let model = PathBuf::from(std::env::var_os("YCODING_TEST_SHERPA_MODEL")?);
        Some(Sherpa::open(&library, &model).unwrap())
    }

    struct Counted<R>(R, usize);

    impl<R: Recognizer> Recognizer for Counted<R> {
        fn accept(&mut self, pcm: &[i16; FRAME_SAMPLES]) -> Result<(), String> {
            self.0.accept(pcm)
        }

        fn poll(&mut self) -> Result<Option<Hypothesis>, String> {
            let next = self.0.poll()?;
            self.1 += usize::from(next.is_some());
            Ok(next)
        }
    }

    struct Replay {
        pcm: Vec<i16>,
        at: usize,
    }

    impl Synth for Replay {
        fn speak(&mut self, _text: &str) -> Result<(), String> {
            self.at = 0;
            Ok(())
        }

        fn read(&mut self, frame: &mut [i16; FRAME_SAMPLES]) -> Rendered {
            if self.at >= self.pcm.len() {
                return Rendered::Done;
            }
            *frame = [0; FRAME_SAMPLES];
            let end = (self.at + FRAME_SAMPLES).min(self.pcm.len());
            frame[..end - self.at].copy_from_slice(&self.pcm[self.at..end]);
            self.at = end;
            Rendered::Frame
        }

        fn cancel(&mut self) {
            self.at = self.pcm.len();
        }
    }

    fn listen(
        recognizer: &mut impl Recognizer,
        voice: &mut Option<Replay>,
        listener: &mut Listener,
        device: &mut Speaker,
        authority: &Authority,
        audio: Vec<[i16; FRAME_SAMPLES]>,
    ) -> Vec<LiveVoiceEvent> {
        let mut events = Vec::new();
        let ticks = audio.len().max(1);
        let mut audio = audio.into_iter();
        for _ in 0..ticks {
            device.mic.extend(audio.next());
            listener
                .tick(device, recognizer, voice, authority, &mut |event| {
                    events.push(event);
                    Ok(())
                })
                .unwrap();
        }
        events
    }

    fn instruction(events: &[LiveVoiceEvent]) -> Option<String> {
        events.iter().find_map(|event| match event {
            LiveVoiceEvent::Instruction { text, .. } => Some(text.to_lowercase()),
            _ => None,
        })
    }

    #[test]
    #[ignore = "needs YCODING_TEST_SHERPA_LIBRARY and YCODING_TEST_SHERPA_MODEL"]
    fn live_sherpa_route_turns_synthesized_speech_into_one_instruction() {
        let mut recognizer = sherpa().expect("sherpa-onnx test assets");
        let authority = Authority::default();
        let events = listen(
            &mut recognizer,
            &mut None,
            &mut Listener::new(&["stop control".into()]),
            &mut Speaker::default(),
            &authority,
            frames(&spoken(REQUEST), 1),
        );
        let text = instruction(&events).expect("a stable sherpa-onnx transcript");
        println!("route=sherpa-onnx transcript={text:?}");
        assert!(text.contains("parallel jobs"), "{text}");
        assert_eq!(authority.counts().1, 0);
    }

    #[test]
    #[ignore = "needs installed SpeechTranscriber assets for en-US on macOS 26+"]
    fn live_apple_route_turns_synthesized_speech_into_a_stable_transcript() {
        let mut recognizer = Apple::open("en-US").unwrap();
        let mut texts = Vec::new();
        for frame in frames(&spoken(REQUEST), 1) {
            recognizer.accept(&frame).unwrap();
        }
        recognizer.finish();
        while let Some(hypothesis) = recognizer.poll().unwrap() {
            if hypothesis.stable {
                texts.push(hypothesis.text);
            }
        }
        let text = texts.join(" ").to_lowercase();
        println!("route=SpeechAnalyzer transcript={text:?}");
        assert!(text.contains("parallel jobs"), "{text}");
    }

    #[test]
    #[ignore = "needs YCODING_TEST_SHERPA_LIBRARY and YCODING_TEST_SHERPA_MODEL"]
    fn live_spoken_reply_echo_is_not_an_instruction() {
        let mut recognizer = Counted(sherpa().expect("sherpa-onnx test assets"), 0);
        let reply = "The parallel jobs slider is highlighted in build settings. Stop control is always available.";
        let mut voice = Some(Replay {
            pcm: spoken(reply),
            at: 0,
        });
        let mut listener = Listener::new(&["stop control".into()]);
        let mut device = Speaker::default();
        let authority = Authority::default();
        listener.say(&mut voice, reply).unwrap();
        let started = Instant::now();
        let mut echo = Vec::new();
        while !echo.contains(&LiveVoiceEvent::Listening) && started.elapsed().as_secs() < 30 {
            let played = device.played as usize;
            let audio = if played + FRAME_SAMPLES <= device.output.len() {
                device.played += FRAME_SAMPLES as u64;
                frames(&device.output[played..played + FRAME_SAMPLES], 30)[..1].to_vec()
            } else {
                vec![]
            };
            echo.extend(listen(
                &mut recognizer,
                &mut voice,
                &mut listener,
                &mut device,
                &authority,
                audio,
            ));
        }
        echo.extend(listen(
            &mut recognizer,
            &mut voice,
            &mut listener,
            &mut device,
            &authority,
            frames(&[], 1),
        ));
        assert!(
            device.output.len() > 24_000,
            "spoken reply played {} samples, control {:?}",
            device.output.len(),
            authority.counts()
        );
        println!("echo hypotheses={} events={echo:?}", recognizer.1);
        assert!(recognizer.1 > 0);
        assert_eq!(instruction(&echo), None);
        assert_eq!(authority.counts(), (0, 0));
    }

    #[test]
    #[ignore = "needs YCODING_TEST_SHERPA_LIBRARY and YCODING_TEST_SHERPA_MODEL"]
    fn live_spoken_stop_phrase_stops_control_with_the_local_recognizer() {
        let mut recognizer = sherpa().expect("sherpa-onnx test assets");
        let authority = Authority::default();
        let mut quiet = frames(&[], 1);
        quiet.extend(frames(&spoken("Stop control."), 1));
        let events = listen(
            &mut recognizer,
            &mut None,
            &mut Listener::new(&["stop control".into()]),
            &mut Speaker::default(),
            &authority,
            quiet,
        );
        println!("route=sherpa-onnx stop phrase events={events:?}");
        assert!(events.contains(&LiveVoiceEvent::StopPhrase));
        assert_eq!(authority.counts().1, 1);
        assert_eq!(instruction(&events), None);
    }
}

#[compio::test]
async fn live_cut_clears_queued_speech_and_keeps_listening() {
    let (commands, input) = async_channel::bounded(8);
    let (end, ended) = async_channel::bounded::<()>(1);
    let (events, updates) = async_channel::bounded(64);
    let authority = Authority::default();
    let mut device = Speaker::default();
    let mut script = Script::default();
    let mut voice = Some(Voice::default());
    let (result, ()) = futures_util::join!(
        run(
            &mut device,
            &mut script,
            &mut voice,
            &authority,
            &[],
            input,
            &ended,
            &events
        ),
        async {
            assert_eq!(updates.recv().await.unwrap(), LiveVoiceEvent::Listening);
            commands
                .send(LiveCommand::Say("Working on it.".into()))
                .await
                .unwrap();
            assert_eq!(updates.recv().await.unwrap(), LiveVoiceEvent::Speaking);
            commands.send(LiveCommand::Cut).await.unwrap();
            assert_eq!(updates.recv().await.unwrap(), LiveVoiceEvent::AudioClear);
            assert_eq!(updates.recv().await.unwrap(), LiveVoiceEvent::Listening);
            end.close();
        }
    );
    assert_eq!(result, Ok(()));
    assert_eq!(voice.unwrap().cancelled, 2);
    assert_eq!(device.interrupted, 1);
    assert_eq!(authority.counts(), (0, 0));
}

mod neural {
    use super::super::neural::{Chunk, Neural, Opener, Stream};
    use super::*;
    use std::{cell::RefCell, rc::Rc};

    type Opened = (
        String,
        u64,
        async_channel::Sender<Chunk>,
        async_channel::Receiver<()>,
        async_channel::Sender<()>,
    );

    #[derive(Clone, Default)]
    struct Network(Rc<RefCell<Vec<Opened>>>);

    impl Opener for Network {
        fn open(&mut self, generation: &str, intent: u64) -> Stream {
            let (chunk, chunks) = async_channel::bounded(8);
            let (cancel, cancelled) = async_channel::bounded(1);
            let (interrupt, interrupted) = async_channel::bounded(1);
            self.0
                .borrow_mut()
                .push((generation.to_owned(), intent, chunk, cancelled, interrupt));
            Stream {
                chunks,
                cancel,
                interrupted,
            }
        }
    }

    struct Cloud {
        network: Network,
        device: Speaker,
        script: Script,
        voice: Option<Neural<Network>>,
        listener: Listener,
        events: Vec<LiveVoiceEvent>,
    }

    impl Cloud {
        fn new() -> Self {
            let network = Network::default();
            Self {
                voice: Some(Neural::new(network.clone())),
                network,
                device: Speaker::default(),
                script: Script::default(),
                listener: Listener::new(&[]),
                events: Vec::new(),
            }
        }

        fn tick(&mut self) {
            let events = &mut self.events;
            self.listener
                .tick(
                    &mut self.device,
                    &mut self.script,
                    &mut self.voice,
                    &Authority::default(),
                    &mut |event| {
                        events.push(event);
                        Ok(())
                    },
                )
                .unwrap();
        }

        fn speak(&mut self, generation: &str, intent: u64) {
            self.listener
                .say_live(
                    &mut self.voice,
                    "Set the limit to eight",
                    generation,
                    intent,
                )
                .unwrap();
            self.tick();
        }

        fn send(&self, stream: usize, chunk: Chunk) -> bool {
            self.network.0.borrow()[stream].2.try_send(chunk).is_ok()
        }

        fn interrupt(&self, stream: usize) {
            let _ = self.network.0.borrow()[stream].4.try_send(());
        }

        fn cancelled(&self, stream: usize) -> bool {
            self.network.0.borrow()[stream].3.is_closed()
        }
    }

    #[test]
    fn live_cloud_summary_plays_through_the_listener_device_only_for_its_task() {
        let mut cloud = Cloud::new();
        cloud.speak("gen_live", 3);
        let opened: Vec<_> = cloud
            .network
            .0
            .borrow()
            .iter()
            .map(|(generation, intent, ..)| (generation.clone(), *intent))
            .collect();
        assert_eq!(opened, [("gen_live".to_owned(), 3)]);
        assert!(cloud.send(0, Chunk::Pcm(vec![900; FRAME_SAMPLES * 2])));
        cloud.tick();
        assert_eq!(cloud.device.output.len(), FRAME_SAMPLES * 2);
        assert!(cloud.events.contains(&LiveVoiceEvent::Speaking));
        assert!(cloud.send(0, Chunk::Pcm(vec![900; FRAME_SAMPLES / 2])));
        assert!(cloud.send(0, Chunk::End));
        cloud.tick();
        assert_eq!(cloud.device.output.len(), FRAME_SAMPLES * 3);
        cloud.device.played = (FRAME_SAMPLES * 3) as u64;
        cloud.tick();
        assert_eq!(cloud.events.last(), Some(&LiveVoiceEvent::Listening));
        assert!(
            cloud
                .voice
                .as_mut()
                .unwrap()
                .speak("Read this aloud")
                .is_err(),
            "cloud speech never reads arbitrary text"
        );
    }

    #[test]
    fn live_cloud_cut_and_a_newer_task_cancel_the_stream_and_drop_late_audio() {
        let mut cloud = Cloud::new();
        cloud.speak("gen_live", 3);
        assert!(cloud.send(0, Chunk::Pcm(vec![900; FRAME_SAMPLES])));
        cloud.tick();
        cloud.speak("gen_live", 4);
        assert!(
            cloud.cancelled(0),
            "a newer summary cancels the older stream"
        );
        assert!(!cloud.send(0, Chunk::Pcm(vec![900; FRAME_SAMPLES])));
        assert!(cloud.send(1, Chunk::Pcm(vec![700; FRAME_SAMPLES * 4])));
        assert!(cloud.listener.cut(&mut cloud.device, &mut cloud.voice));
        assert!(cloud.cancelled(1), "a cut cancels the network request");
        let played = cloud.device.output.len();
        cloud.tick();
        assert_eq!(
            cloud.device.output.len(),
            played,
            "no buffered audio after a cut"
        );
        assert_eq!(cloud.device.interrupted, 1);
    }

    #[test]
    fn live_cloud_failure_is_reported_and_listening_continues() {
        let mut cloud = Cloud::new();
        cloud.speak("gen_live", 3);
        assert!(cloud.send(0, Chunk::Failed("The voice service is busy.".into())));
        cloud.tick();
        assert!(
            cloud.events.contains(&LiveVoiceEvent::SpeechFailed(
                "The voice service is busy.".into()
            )),
            "{:?}",
            cloud.events
        );
        assert_eq!(cloud.events.last(), Some(&LiveVoiceEvent::Listening));
        cloud.speak("gen_live", 4);
        drop(cloud.network.0.borrow_mut().remove(1));
        cloud.tick();
        assert!(
            cloud.events.iter().any(|event| matches!(event, LiveVoiceEvent::SpeechFailed(reason) if reason.contains("before it finished"))),
            "{:?}",
            cloud.events
        );
    }

    #[test]
    fn live_cloud_interruption_cuts_the_device_ahead_of_queued_audio_and_keeps_listening() {
        let mut cloud = Cloud::new();
        cloud.speak("gen_live", 3);
        for _ in 0..6 {
            assert!(cloud.send(0, Chunk::Pcm(vec![900; FRAME_SAMPLES * 4])));
        }
        cloud.tick();
        let played = cloud.device.output.len();
        assert_eq!(played, FRAME_SAMPLES * super::super::DEVICE_BUFFERS);
        cloud.interrupt(0);
        cloud.tick();
        assert_eq!(cloud.device.interrupted, 1, "the device is cut at once");
        assert_eq!(
            cloud.device.output.len(),
            played,
            "no queued audio plays after it"
        );
        assert!(cloud.cancelled(0));
        assert!(cloud.events.contains(&LiveVoiceEvent::AudioClear));
        assert_eq!(cloud.events.last(), Some(&LiveVoiceEvent::Listening));
        cloud.tick();
        assert_eq!(cloud.device.output.len(), played);
    }

    #[test]
    fn live_cloud_interruption_from_an_older_stream_never_cuts_a_newer_one() {
        let mut cloud = Cloud::new();
        cloud.speak("gen_live", 3);
        cloud.speak("gen_live", 4);
        assert!(cloud.send(1, Chunk::Pcm(vec![900; FRAME_SAMPLES * 2])));
        cloud.interrupt(0);
        cloud.tick();
        assert_eq!(cloud.device.interrupted, 0);
        assert_eq!(cloud.device.output.len(), FRAME_SAMPLES * 2);
        assert!(!cloud.cancelled(1));
    }
}
