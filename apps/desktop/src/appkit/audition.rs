use super::*;
use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DeviceVoice {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) language: String,
    pub(crate) note: String,
}

pub(crate) fn device_voices() -> Vec<DeviceVoice> {
    let pool = msg!(class(c"NSAutoreleasePool"), c"new"; Id);
    let voices = msg!(class(c"AVSpeechSynthesisVoice"), c"speechVoices"; Id);
    let count = if voices.is_null() {
        0
    } else {
        msg!(voices, c"count"; usize)
    };
    let mut rows = (0..count)
        .filter_map(|index| {
            let voice = msg!(voices, c"objectAtIndex:", index => usize; Id);
            if msg!(voice, c"voiceTraits"; usize) != 0 {
                return None;
            }
            let quality = msg!(voice, c"quality"; isize);
            let language = rust_string(msg!(voice, c"language"; Id));
            Some(DeviceVoice {
                id: rust_string(msg!(voice, c"identifier"; Id)),
                name: rust_string(msg!(voice, c"name"; Id)),
                note: format!(
                    "{language} · {} quality · installed on this Mac",
                    match quality {
                        3 => "Premium",
                        2 => "Enhanced",
                        _ => "Default",
                    }
                ),
                language,
            })
        })
        .collect::<Vec<_>>();
    msg!(pool, c"drain");
    rows.sort_by(|left, right| left.name.cmp(&right.name).then(left.id.cmp(&right.id)));
    rows.dedup_by(|left, right| left.id == right.id);
    rows
}

#[derive(Default)]
struct Collected {
    samples: Vec<f32>,
    rate: f64,
    ended: bool,
    last: Option<Instant>,
}

pub(crate) struct Render {
    synthesizer: Id,
    _callback: block2::RcBlock<dyn Fn(Id)>,
    collected: Arc<Mutex<Collected>>,
    started: Instant,
}

pub(crate) enum Rendered {
    Pending,
    Ready { samples: Vec<i16>, rate: u32 },
    Failed(String),
}

const RENDER_LIMIT: Duration = Duration::from_secs(12);
const MAX_SECONDS: f64 = 20.;

impl Render {
    pub(crate) fn start(voice: &str, text: &str) -> Result<Self, String> {
        let pool = msg!(class(c"NSAutoreleasePool"), c"new"; Id);
        let result = Self::prepare(voice, text);
        msg!(pool, c"drain");
        result
    }

    fn prepare(voice: &str, text: &str) -> Result<Self, String> {
        let chosen =
            msg!(class(c"AVSpeechSynthesisVoice"), c"voiceWithIdentifier:", ns(voice) => Id; Id);
        if chosen.is_null() {
            return Err("This voice is no longer installed on this Mac. Choose another voice or reinstall it in System Settings › Accessibility › Spoken Content.".into());
        }
        let utterance =
            msg!(class(c"AVSpeechUtterance"), c"speechUtteranceWithString:", ns(text) => Id; Id);
        if utterance.is_null() {
            return Err("The system voice could not prepare the sample.".into());
        }
        msg!(utterance, c"setVoice:", chosen => Id);
        let synthesizer = msg!(class(c"AVSpeechSynthesizer"), c"new"; Id);
        if synthesizer.is_null() {
            return Err("The system speech synthesizer is unavailable.".into());
        }
        let collected = Arc::new(Mutex::new(Collected::default()));
        let sink = collected.clone();
        let callback = block2::RcBlock::new(move |buffer: Id| {
            if buffer.is_null() {
                return;
            }
            let frames = msg!(buffer, c"frameLength"; u32) as usize;
            let format = msg!(buffer, c"format"; Id);
            let mut collected = sink.lock().unwrap_or_else(|poison| poison.into_inner());
            collected.last = Some(Instant::now());
            if frames == 0 || format.is_null() {
                collected.ended = true;
                return;
            }
            let rate = msg!(format, c"sampleRate"; f64);
            let common = msg!(format, c"commonFormat"; usize);
            collected.rate = rate;
            if collected.samples.len() as f64 > rate * MAX_SECONDS {
                collected.ended = true;
                return;
            }
            match common {
                1 => {
                    let channels = msg!(buffer, c"floatChannelData"; *const *const f32);
                    if !channels.is_null() {
                        let data = unsafe { std::slice::from_raw_parts(*channels, frames) };
                        collected.samples.extend_from_slice(data);
                    }
                }
                3 => {
                    let channels = msg!(buffer, c"int16ChannelData"; *const *const i16);
                    if !channels.is_null() {
                        let data = unsafe { std::slice::from_raw_parts(*channels, frames) };
                        collected
                            .samples
                            .extend(data.iter().map(|sample| f32::from(*sample) / 32768.));
                    }
                }
                _ => collected.ended = true,
            }
        });
        msg!(synthesizer, c"writeUtterance:toBufferCallback:", utterance => Id, block2::RcBlock::as_ptr(&callback).cast::<c_void>() => Id);
        Ok(Self {
            synthesizer,
            _callback: callback,
            collected,
            started: Instant::now(),
        })
    }

    pub(crate) fn poll(&self) -> Rendered {
        let collected = self
            .collected
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let quiet = collected
            .last
            .is_some_and(|last| last.elapsed() > Duration::from_millis(900));
        if !(collected.ended || (quiet && !collected.samples.is_empty())) {
            if self.started.elapsed() > RENDER_LIMIT {
                return Rendered::Failed(
                    "The system voice did not finish the sample in time.".into(),
                );
            }
            return Rendered::Pending;
        }
        if collected.samples.is_empty() || collected.rate.is_nan() || collected.rate <= 0. {
            return Rendered::Failed("The system voice produced no audio for this sample.".into());
        }
        Rendered::Ready {
            samples: collected
                .samples
                .iter()
                .map(|sample| (sample.clamp(-1., 1.) * 32767.) as i16)
                .collect(),
            rate: collected.rate.round() as u32,
        }
    }
}

impl Drop for Render {
    fn drop(&mut self) {
        let _ = msg!(self.synthesizer, c"stopSpeakingAtBoundary:", 0isize => isize; Bool);
        msg!(self.synthesizer, c"release");
    }
}

pub(crate) struct Player(Id);

impl Player {
    pub(crate) fn play(wav: &[u8], rate: f32, volume: f32) -> Result<Self, String> {
        let pool = msg!(class(c"NSAutoreleasePool"), c"new"; Id);
        let data = msg!(class(c"NSData"), c"dataWithBytes:length:", wav.as_ptr() => *const u8, wav.len() => usize; Id);
        let player = msg!(class(c"AVAudioPlayer"), c"alloc"; Id);
        let player =
            msg!(player, c"initWithData:error:", data => Id, null_mut::<Id>() => *mut Id; Id);
        if !player.is_null()
            && let Some(uid) = ycoding_client::voice_device::preferred_output()
        {
            msg!(player, c"setCurrentDevice:", ns(&uid) => Id);
        }
        msg!(pool, c"drain");
        if player.is_null() {
            return Err("The audio output could not open this sample.".into());
        }
        let player = Self(player);
        msg!(player.0, c"setEnableRate:", true as Bool => Bool);
        msg!(player.0, c"setRate:", rate => f32);
        msg!(player.0, c"setVolume:", volume => f32);
        if msg!(player.0, c"play"; Bool) == false as Bool {
            return Err("The audio output did not start. Check the selected output device.".into());
        }
        Ok(player)
    }

    pub(crate) fn position(&self) -> f64 {
        msg!(self.0, c"currentTime"; f64)
    }

    pub(crate) fn duration(&self) -> f64 {
        msg!(self.0, c"duration"; f64)
    }

    pub(crate) fn playing(&self) -> bool {
        msg!(self.0, c"isPlaying"; Bool) != false as Bool
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        msg!(self.0, c"stop");
        msg!(self.0, c"release");
    }
}

#[cfg(feature = "visual-fixture")]
#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    static kCFRunLoopDefaultMode: Id;
    fn CFRunLoopRunInMode(mode: Id, seconds: f64, once: u8) -> i32;
}

#[cfg(feature = "visual-fixture")]
pub(crate) fn check(output: &std::path::Path, audible: bool) -> Result<(), String> {
    use crate::voice_audio::{self, Cue, CueKind, Locale, Persona};
    let volume = if audible { 1. } else { 0. };
    let spin = |seconds: f64| unsafe {
        CFRunLoopRunInMode(kCFRunLoopDefaultMode, seconds, 0);
    };
    let voices = device_voices();
    let english = voices
        .iter()
        .filter(|voice| Locale::En.matches(&voice.language))
        .take(2)
        .collect::<Vec<_>>();
    if english.len() < 2 {
        return Err("This Mac needs two installed English system voices".into());
    }
    let mut rows = Vec::new();
    let mut renders = Vec::new();
    for (voice, persona) in [
        (english[0], Persona::Direct),
        (english[1], Persona::Direct),
        (english[0], Persona::Coach),
    ] {
        let text = persona.sample(Locale::En);
        let began = Instant::now();
        let render = Render::start(&voice.id, text)?;
        let (samples, rate) = loop {
            match render.poll() {
                Rendered::Pending => spin(0.02),
                Rendered::Ready { samples, rate } => break (samples, rate),
                Rendered::Failed(error) => return Err(error),
            }
        };
        let rendered = began.elapsed().as_millis();
        let seconds = samples.len() as f64 / f64::from(rate);
        let bars = voice_audio::bars(&samples);
        let active = bars.iter().filter(|bar| **bar > 0.2).count();
        if !(0.8..12.).contains(&seconds) || active <= 20 {
            return Err(format!(
                "{} produced {seconds:.2}s with {active} active bars",
                voice.id
            ));
        }
        let speed = 1.3_f32;
        let player = Player::play(&voice_audio::wav(&samples, rate), speed, volume)?;
        let started = Instant::now();
        spin(0.4);
        let position = player.position();
        let playing = player.playing();
        while audible && player.playing() && started.elapsed() < Duration::from_secs(15) {
            spin(0.05);
        }
        drop(player);
        if !playing || position < 0.2 {
            return Err(format!(
                "{} playback did not advance: {position:.3}s",
                voice.id
            ));
        }
        rows.push(serde_json::json!({
            "voiceId": voice.id,
            "voiceName": voice.name,
            "persona": persona.label(),
            "text": text,
            "sampleRate": rate,
            "audioSeconds": (seconds * 1000.).round() / 1000.,
            "renderMs": rendered,
            "activeBars": active,
            "playbackRate": speed,
            "positionAfterMs": started.elapsed().as_millis(),
            "position": (position * 1000.).round() / 1000.,
            "volume": volume,
        }));
        renders.push(samples);
    }
    if renders[0] == renders[1] || renders[0] == renders[2] || renders[2].len() <= renders[0].len()
    {
        return Err("Voices or personas did not change the rendered audio".into());
    }
    let missing = Render::start("com.example.voice.missing", "x")
        .err()
        .unwrap_or_default();
    if !missing.contains("no longer installed") {
        return Err("A missing voice was not reported".into());
    }
    let mut cues = Vec::new();
    for cue in [Cue::Glass, Cue::Felt] {
        for kind in CueKind::ALL {
            let samples = voice_audio::cue_samples(cue, kind);
            let player = Player::play(
                &voice_audio::wav(&samples, voice_audio::CUE_RATE),
                1.,
                volume,
            )?;
            let duration = player.duration();
            let started = Instant::now();
            while audible && player.playing() && started.elapsed() < Duration::from_secs(2) {
                spin(0.02);
            }
            drop(player);
            if audible {
                spin(0.25);
            }
            cues.push(serde_json::json!({
                "cue": cue.label(),
                "kind": kind.label(),
                "seconds": (duration * 1000.).round() / 1000.,
            }));
        }
    }
    std::fs::create_dir_all(output).map_err(|error| error.to_string())?;
    let report = serde_json::json!({
        "audible": audible,
        "auditions": rows,
        "cues": cues,
        "missingVoice": missing,
    });
    std::fs::write(
        output.join("audition.json"),
        serde_json::to_vec_pretty(&report).map_err(|error| error.to_string())?,
    )
    .map_err(|error| error.to_string())?;
    println!(
        "{}",
        serde_json::to_string_pretty(&report).map_err(|error| error.to_string())?
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::voice_audio::{self, Cue, CueKind};

    #[test]
    fn a_synthesized_cue_plays_through_the_audio_output() {
        let samples = voice_audio::cue_samples(Cue::Glass, CueKind::Done);
        let player =
            Player::play(&voice_audio::wav(&samples, voice_audio::CUE_RATE), 1., 0.).unwrap();
        assert!((player.duration() - samples.len() as f64 / 22_050.).abs() < 0.01);
        assert!(player.playing());
    }
}
