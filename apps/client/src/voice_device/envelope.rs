use super::FRAME_SAMPLES;

const FFT_SIZE: usize = 512;
const PRE_EMPHASIS: f32 = 0.97;
const SPEECH_BINS: std::ops::RangeInclusive<usize> = 4..=37;
const FRICATIVE_BINS: std::ops::RangeInclusive<usize> = 43..=107;
const FULL_SCALE_POWER: f32 = 14_400.0;
const SILENT_DBFS: f32 = -160.0;
const SPEECH_DBFS: f32 = -55.0;
const ONSET_DB: f32 = 10.0;
const FRICATIVE_ONSET_DB: f32 = 26.0;
const HOLD_DB: f32 = 6.0;
const QUIET_RISE_DB: f32 = 0.3;
const SPEECH_RISE_DB: f32 = 0.05;
const WARM_UP_FRAMES: u16 = 10;
const ONSET_FRAMES: u8 = 3;
const RELEASE_FRAMES: u16 = 25;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Envelope {
    Silence,
    Onset,
    Speech,
    Release,
}

pub(super) struct SpeechEnvelope {
    window: [f32; FRAME_SAMPLES],
    twiddles: Vec<(f32, f32)>,
    floor: [f32; 2],
    seen: u16,
    above: u8,
    below: u16,
    speaking: bool,
}

impl SpeechEnvelope {
    pub(super) fn new() -> Self {
        let tau = std::f32::consts::TAU;
        Self {
            window: std::array::from_fn(|index| {
                0.5 - 0.5 * (tau * index as f32 / (FRAME_SAMPLES - 1) as f32).cos()
            }),
            twiddles: (0..FFT_SIZE / 2)
                .map(|k| {
                    let angle = -tau * k as f32 / FFT_SIZE as f32;
                    (angle.cos(), angle.sin())
                })
                .collect(),
            floor: [SILENT_DBFS; 2],
            seen: 0,
            above: 0,
            below: 0,
            speaking: false,
        }
    }

    pub(super) fn levels(&self, pcm: &[i16; FRAME_SAMPLES]) -> [f32; 2] {
        let mut re = [0_f32; FFT_SIZE];
        let mut im = [0_f32; FFT_SIZE];
        let mut previous = f32::from(pcm[0]);
        for (index, sample) in pcm.iter().enumerate() {
            let sample = f32::from(*sample);
            re[index] = (sample - PRE_EMPHASIS * previous) / 32768.0 * self.window[index];
            previous = sample;
        }
        let bits = FFT_SIZE.trailing_zeros();
        for index in 0..FFT_SIZE {
            let reversed = index.reverse_bits() >> (usize::BITS - bits);
            if reversed > index {
                re.swap(index, reversed);
            }
        }
        let mut span = 2;
        while span <= FFT_SIZE {
            let stride = FFT_SIZE / span;
            for start in (0..FFT_SIZE).step_by(span) {
                for offset in 0..span / 2 {
                    let (cos, sin) = self.twiddles[offset * stride];
                    let (a, b) = (start + offset, start + offset + span / 2);
                    let tr = re[b] * cos - im[b] * sin;
                    let ti = re[b] * sin + im[b] * cos;
                    re[b] = re[a] - tr;
                    im[b] = im[a] - ti;
                    re[a] += tr;
                    im[a] += ti;
                }
            }
            span *= 2;
        }
        [SPEECH_BINS, FRICATIVE_BINS].map(|bins| {
            let power: f32 = bins.map(|bin| re[bin] * re[bin] + im[bin] * im[bin]).sum();
            (10.0 * (power / FULL_SCALE_POWER).log10()).max(SILENT_DBFS)
        })
    }

    pub(super) fn frame(&mut self, pcm: &[i16; FRAME_SAMPLES], gate_dbfs: f32) -> Envelope {
        let levels = self.levels(pcm);
        if self.seen < WARM_UP_FRAMES {
            self.floor = if self.seen == 0 {
                levels
            } else {
                [0, 1].map(|band| self.floor[band].min(levels[band]))
            };
            self.seen += 1;
            return Envelope::Silence;
        }
        let rise = if self.speaking {
            SPEECH_RISE_DB
        } else {
            QUIET_RISE_DB
        };
        let previous = self.floor;
        self.floor = [0, 1].map(|band| {
            let (level, previous) = (levels[band], previous[band]);
            if level < previous {
                previous + (level - previous) * 0.5
            } else {
                previous + (level - previous).min(rise)
            }
        });
        let rising = |margins: [f32; 2]| {
            (0..2).any(|band| {
                levels[band] > SPEECH_DBFS.max(gate_dbfs)
                    && levels[band] > previous[band] + margins[band]
            })
        };
        if self.speaking {
            if rising([HOLD_DB; 2]) {
                self.below = 0;
                return Envelope::Speech;
            }
            self.below += 1;
            if self.below < RELEASE_FRAMES {
                return Envelope::Speech;
            }
            self.speaking = false;
            self.below = 0;
            return Envelope::Release;
        }
        if !rising([ONSET_DB, FRICATIVE_ONSET_DB]) {
            self.above = 0;
            return Envelope::Silence;
        }
        self.above += 1;
        if self.above < ONSET_FRAMES {
            return Envelope::Silence;
        }
        self.above = 0;
        self.speaking = true;
        Envelope::Onset
    }
}
