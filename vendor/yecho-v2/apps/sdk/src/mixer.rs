use crate::{Cancellation, OUTPUT_HZ, engine::lock};
use std::{
    collections::VecDeque,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

const SECOND: usize = OUTPUT_HZ as usize;
/// A provider session opens with a burst of this length, then keeps real time. Audio that ran dry
/// waits for it again, so one stall is one gap instead of a stutter.
const RESERVE: usize = SECOND * 3 / 4;
/// Pauses are skipped while more than this is waiting, so a late chunk adds no lasting delay.
const EXCESS: usize = SECOND / 2;
const CAPACITY: usize = SECOND * 30;
const PATIENCE: Duration = Duration::from_millis(750);

/// Marks the first translated sound of one utterance.
#[derive(Clone, Copy)]
pub(crate) struct Mark {
    pub onset: Instant,
    pub received: Instant,
}

#[derive(Default)]
struct Buffer {
    pcm: VecDeque<i16>,
    marks: VecDeque<(usize, Mark)>,
    since: Option<Instant>,
    voiced: bool,
    ready: bool,
    closed: bool,
}

impl Buffer {
    fn ready(&mut self) -> bool {
        self.ready |= self.closed
            || self.pcm.len() >= RESERVE
            || self.since.is_some_and(|at| at.elapsed() >= PATIENCE);
        self.ready && !self.pcm.is_empty()
    }
    fn empty(&mut self) {
        self.pcm.clear();
        self.marks.clear();
        self.since = None;
        self.voiced = false;
        self.ready = false;
    }
}

/// Continuous translated audio from one provider session.
pub(crate) struct Lane {
    buffer: Mutex<Buffer>,
    cancel: Cancellation,
}

impl Lane {
    pub fn write(&self, pcm: &[i16], voiced: bool, mark: Option<Mark>) -> usize {
        let mut b = lock(&self.buffer);
        if !voiced && (b.ready || !b.voiced) && b.pcm.len() > EXCESS {
            return 0;
        }
        let at = b.pcm.len();
        b.marks.extend(mark.map(|mark| (at, mark)));
        let accepted = pcm.len().min(CAPACITY - at);
        b.pcm.extend(&pcm[..accepted]);
        b.since.get_or_insert_with(Instant::now);
        b.voiced |= voiced;
        pcm.len() - accepted
    }
    pub fn clear(&self) {
        lock(&self.buffer).empty();
    }
    pub fn close(&self) {
        lock(&self.buffer).closed = true;
    }
    fn live(&self) -> bool {
        let b = lock(&self.buffer);
        !self.cancel.cancelled() && (!b.closed || b.voiced && !b.pcm.is_empty())
    }
    fn ready(&self) -> bool {
        let mut b = lock(&self.buffer);
        b.voiced && b.ready()
    }
}

/// Mixes every session into the single private destination, so no speaker waits for another.
#[derive(Default)]
pub(crate) struct Mixer {
    lanes: Mutex<Vec<Arc<Lane>>>,
    due: Mutex<Vec<Mark>>,
    device: Mutex<Cancellation>,
    pub muted: AtomicBool,
}

impl Mixer {
    pub fn lane(&self, cancel: &Cancellation) -> Arc<Lane> {
        let lane = Arc::new(Lane {
            buffer: Mutex::default(),
            cancel: cancel.clone(),
        });
        lock(&self.lanes).push(lane.clone());
        lane
    }
    pub fn ready(&self) -> bool {
        let mut lanes = lock(&self.lanes);
        lanes.retain(|lane| lane.live());
        lanes.iter().any(|lane| lane.ready())
    }
    pub fn clear(&self) {
        for lane in lock(&self.lanes).iter() {
            lane.clear();
        }
    }
    /// Silence audio already handed to the device. The other lanes resume at once.
    pub fn cut(&self) {
        lock(&self.device).cancel();
    }
    pub fn device(&self) -> Cancellation {
        let mut device = lock(&self.device);
        *device = Cancellation::default();
        device.clone()
    }
    pub fn due(&self) -> Vec<Mark> {
        std::mem::take(&mut lock(&self.due))
    }
    pub fn read(&self, limit: usize) -> Option<Vec<i16>> {
        let mut lanes = lock(&self.lanes);
        lanes.retain(|lane| lane.live());
        if lanes.is_empty() {
            return None;
        }
        let mut mixed: Vec<i32> = Vec::with_capacity(limit);
        for lane in lanes.iter() {
            let mut b = lock(&lane.buffer);
            if !b.ready() {
                continue;
            }
            let size = limit.min(b.pcm.len());
            if mixed.len() < size {
                mixed.resize(size, 0);
            }
            for (sum, sample) in mixed.iter_mut().zip(b.pcm.drain(..size)) {
                *sum += i32::from(sample);
            }
            while b.marks.front().is_some_and(|(at, _)| *at < size) {
                lock(&self.due).extend(b.marks.pop_front().map(|(_, mark)| mark));
            }
            for (at, _) in &mut b.marks {
                *at -= size;
            }
            if b.pcm.is_empty() {
                b.empty();
            }
        }
        if self.muted.load(Ordering::Acquire) {
            lock(&self.due).clear();
            mixed.clear();
        }
        Some(
            mixed
                .into_iter()
                .map(|v| v.clamp(i16::MIN.into(), i16::MAX.into()) as i16)
                .collect(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CHUNK: usize = SECOND / 4;

    fn lane(mixer: &Mixer, level: i16, chunks: usize) -> (Arc<Lane>, Cancellation) {
        let cancel = Cancellation::default();
        let lane = mixer.lane(&cancel);
        for _ in 0..chunks {
            assert_eq!(lane.write(&[level; CHUNK], true, None), 0);
        }
        (lane, cancel)
    }

    #[test]
    fn overlapping_speakers_are_heard_together_and_a_dry_one_blocks_nobody() {
        let mixer = Mixer::default();
        let (first, _) = lane(&mixer, 100, 3);
        assert_eq!(mixer.read(4), Some(vec![100; 4]));
        let (second, _) = lane(&mixer, 1000, 2);
        assert_eq!(
            mixer.read(4),
            Some(vec![100; 4]),
            "played without a reserve"
        );
        second.write(&[1000; 4 * CHUNK], true, None);
        assert_eq!(mixer.read(4), Some(vec![1100; 4]));
        while !lock(&first.buffer).pcm.is_empty() {
            mixer.read(480);
        }
        assert_eq!(mixer.read(4), Some(vec![1000; 4]));
        first.write(&[i16::MAX; CHUNK], true, None);
        assert_eq!(mixer.read(1), Some(vec![1000]), "a dry speaker stuttered");
        first.write(&[i16::MAX; 2 * CHUNK], true, None);
        assert_eq!(mixer.read(1), Some(vec![i16::MAX]), "loud speakers wrapped");
    }

    #[test]
    fn closing_one_session_leaves_the_others_playing() {
        let mixer = Mixer::default();
        let (_, withdrawn) = lane(&mixer, 100, 3);
        let (other, _) = lane(&mixer, 1000, 3);
        let device = mixer.device();
        withdrawn.cancel();
        mixer.cut();
        assert!(device.cancelled());
        assert_eq!(mixer.read(4), Some(vec![1000; 4]));
        assert!(!mixer.device().cancelled());
        other.close();
        while mixer.read(4800).is_some_and(|pcm| !pcm.is_empty()) {}
        assert_eq!(mixer.read(1), None);
    }

    #[test]
    fn closed_silent_sessions_leave_no_audio_or_lanes_behind() {
        let mixer = Mixer::default();
        for _ in 0..20 {
            let lane = mixer.lane(&Cancellation::default());
            lane.write(&[0; CHUNK], false, None);
            lane.close();
            assert!(!mixer.ready());
            assert!(mixer.read(480).is_none());
        }
    }

    #[test]
    fn silence_alone_never_opens_the_device_or_piles_up() {
        let mixer = Mixer::default();
        let lane = mixer.lane(&Cancellation::default());
        for _ in 0..200 {
            assert_eq!(lane.write(&[0; CHUNK], false, None), 0);
        }
        assert!(!mixer.ready());
        assert!(lock(&lane.buffer).pcm.len() <= EXCESS + CHUNK);
        lane.write(&[7; CHUNK], true, None);
        assert!(mixer.ready());
    }

    #[test]
    fn a_late_chunk_adds_no_lasting_delay_and_speech_is_never_skipped() {
        let mixer = Mixer::default();
        let (lane, _) = lane(&mixer, 100, 8);
        for _ in 0..20 {
            lane.write(&[0; CHUNK], false, None);
            mixer.read(CHUNK);
        }
        let waiting = lock(&lane.buffer).pcm.len();
        assert!((1..=EXCESS + CHUNK).contains(&waiting), "{waiting}");
        lane.write(&[7; CHUNK], true, None);
        lane.write(&[7; CHUNK], true, None);
        assert_eq!(lock(&lane.buffer).pcm.len(), waiting + 2 * CHUNK);
        assert_eq!(
            lane.write(&vec![7; CAPACITY], true, None),
            waiting + 2 * CHUNK
        );
    }
}
