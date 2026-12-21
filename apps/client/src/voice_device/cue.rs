use serde::{Deserialize, Serialize};
use std::time::{Duration, Instant};

pub const CUE_RATE: u32 = 22_050;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Cue {
    #[default]
    Glass,
    Felt,
    Off,
}

impl Cue {
    pub const ALL: [Self; 3] = [Self::Glass, Self::Felt, Self::Off];

    pub fn label(self) -> &'static str {
        match self {
            Self::Glass => "Glass",
            Self::Felt => "Felt",
            Self::Off => "Off",
        }
    }

    pub fn summary(self) -> &'static str {
        match self {
            Self::Glass => "Clear, high chimes",
            Self::Felt => "Soft, low notes",
            Self::Off => "No interface sounds",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CueKind {
    Listen,
    Pause,
    Done,
}

impl CueKind {
    pub const ALL: [Self; 3] = [Self::Listen, Self::Pause, Self::Done];

    pub fn label(self) -> &'static str {
        match self {
            Self::Listen => "Listen",
            Self::Pause => "Pause",
            Self::Done => "Done",
        }
    }
}

fn notes(cue: Cue, kind: CueKind) -> &'static [f32] {
    match (cue, kind) {
        (Cue::Off, _) => &[],
        (Cue::Glass, CueKind::Listen) => &[1567.98, 2093.0],
        (Cue::Glass, CueKind::Pause) => &[1760.0],
        (Cue::Glass, CueKind::Done) => &[2093.0, 1567.98, 2637.02],
        (Cue::Felt, CueKind::Listen) => &[392.0, 523.25],
        (Cue::Felt, CueKind::Pause) => &[440.0],
        (Cue::Felt, CueKind::Done) => &[523.25, 392.0, 659.26],
    }
}

pub fn cue_samples(cue: Cue, kind: CueKind) -> Vec<i16> {
    let notes = notes(cue, kind);
    if notes.is_empty() {
        return Vec::new();
    }
    let rate = CUE_RATE as f32;
    let spacing = (0.11 * rate) as usize;
    let ring = (match cue {
        Cue::Glass => 0.42,
        Cue::Felt | Cue::Off => 0.34,
    } * rate) as usize;
    let mut mix = vec![0f32; spacing * (notes.len() - 1) + ring];
    for (index, frequency) in notes.iter().enumerate() {
        for step in 0..ring {
            let time = step as f32 / rate;
            let (attack, decay, partial, gain) = match cue {
                Cue::Glass => (
                    0.003,
                    9.0,
                    0.22 * (std::f32::consts::TAU * frequency * 2.76 * time).sin()
                        * (-24.0 * time).exp(),
                    0.32,
                ),
                Cue::Felt | Cue::Off => (
                    0.018,
                    7.0,
                    0.12 * (std::f32::consts::TAU * frequency * 2.0 * time).sin(),
                    0.36,
                ),
            };
            let envelope = (time / attack).min(1.) * (-decay * time).exp();
            let tone = (std::f32::consts::TAU * frequency * time).sin() + partial;
            mix[index * spacing + step] += tone * envelope * gain;
        }
    }
    mix.into_iter()
        .map(|value| (value.clamp(-1., 1.) * f32::from(i16::MAX)) as i16)
        .collect()
}

pub fn wav(samples: &[i16], rate: u32) -> Vec<u8> {
    let data = (samples.len() * 2) as u32;
    let mut bytes = Vec::with_capacity(44 + data as usize);
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&(36 + data).to_le_bytes());
    bytes.extend_from_slice(b"WAVEfmt ");
    bytes.extend_from_slice(&16u32.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&rate.to_le_bytes());
    bytes.extend_from_slice(&(rate * 2).to_le_bytes());
    bytes.extend_from_slice(&2u16.to_le_bytes());
    bytes.extend_from_slice(&16u16.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&data.to_le_bytes());
    for sample in samples {
        bytes.extend_from_slice(&sample.to_le_bytes());
    }
    bytes
}

#[derive(Default)]
pub struct CueGate {
    last: Option<(CueKind, Instant)>,
}

impl CueGate {
    pub const SPACING: Duration = Duration::from_millis(700);

    pub fn admit(&mut self, cue: Cue, kind: CueKind, now: Instant) -> bool {
        if cue == Cue::Off {
            return false;
        }
        if self.last.is_some_and(|(previous, at)| {
            previous == kind || now.saturating_duration_since(at) < Self::SPACING
        }) {
            return false;
        }
        self.last = Some((kind, now));
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cues_are_short_distinct_wav_chimes_and_off_is_silent() {
        for kind in CueKind::ALL {
            let glass = cue_samples(Cue::Glass, kind);
            let felt = cue_samples(Cue::Felt, kind);
            assert!(!glass.is_empty() && glass != felt);
            assert!(glass.len() < CUE_RATE as usize);
            assert!(cue_samples(Cue::Off, kind).is_empty());
        }
        let listen = cue_samples(Cue::Glass, CueKind::Listen);
        let pause = cue_samples(Cue::Glass, CueKind::Pause);
        let done = cue_samples(Cue::Glass, CueKind::Done);
        assert_ne!(listen, pause);
        assert_ne!(pause, done);
        assert_ne!(listen, done);

        let bytes = wav(&pause, CUE_RATE);
        assert_eq!(&bytes[..4], b"RIFF");
        assert_eq!(&bytes[8..16], b"WAVEfmt ");
        assert_eq!(
            u32::from_le_bytes(bytes[24..28].try_into().unwrap()),
            CUE_RATE
        );
    }

    #[test]
    fn cue_gate_admits_confirmed_transitions_once_without_overlap() {
        let start = Instant::now();
        let mut gate = CueGate::default();
        assert!(gate.admit(Cue::Glass, CueKind::Listen, start));
        assert!(!gate.admit(Cue::Glass, CueKind::Listen, start + Duration::from_secs(5)));
        assert!(!gate.admit(
            Cue::Glass,
            CueKind::Pause,
            start + Duration::from_millis(100)
        ));
        assert!(gate.admit(Cue::Glass, CueKind::Pause, start + Duration::from_secs(1)));
        assert!(!gate.admit(Cue::Off, CueKind::Done, start + Duration::from_secs(3)));
        assert!(gate.admit(Cue::Felt, CueKind::Done, start + Duration::from_secs(3)));
    }
}
