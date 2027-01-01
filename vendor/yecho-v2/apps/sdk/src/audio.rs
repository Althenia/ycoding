use crate::{engine::lock, mixer::Mixer};
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
};

#[derive(Default)]
struct Buffer {
    pcm: VecDeque<i16>,
    finished: bool,
}

pub struct PrivateAudio {
    buffer: Mutex<Buffer>,
    capacity: usize,
    mixer: Option<Arc<Mixer>>,
}

impl PrivateAudio {
    pub(crate) fn mixed(mixer: Arc<Mixer>) -> Self {
        Self {
            mixer: Some(mixer),
            ..Self::stream(0)
        }
    }
    pub fn complete(pcm: Vec<i16>) -> Self {
        Self {
            capacity: pcm.len(),
            buffer: Mutex::new(Buffer {
                pcm: pcm.into(),
                finished: true,
            }),
            mixer: None,
        }
    }
    pub fn stream(capacity: usize) -> Self {
        Self {
            capacity,
            buffer: Mutex::default(),
            mixer: None,
        }
    }
    pub fn write(&self, pcm: &[i16]) -> usize {
        let mut buffer = lock(&self.buffer);
        if buffer.finished {
            return 0;
        }
        let accepted = pcm.len().min(self.capacity - buffer.pcm.len());
        buffer.pcm.extend(&pcm[..accepted]);
        accepted
    }
    pub fn read(&self, limit: usize) -> Option<Vec<i16>> {
        if let Some(mixer) = &self.mixer {
            return mixer.read(limit);
        }
        let mut buffer = lock(&self.buffer);
        if buffer.finished && buffer.pcm.is_empty() {
            return None;
        }
        let size = limit.min(buffer.pcm.len());
        Some(buffer.pcm.drain(..size).collect())
    }
    pub fn clear(&self) {
        lock(&self.buffer).pcm.clear();
    }
    pub fn finish(&self) {
        lock(&self.buffer).finished = true;
    }
    pub fn finished(&self) -> bool {
        lock(&self.buffer).finished
    }
    pub fn len(&self) -> usize {
        lock(&self.buffer).pcm.len()
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}
