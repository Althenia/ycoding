use crate::Preferences;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

#[derive(Clone, Default)]
pub struct Authorization(Arc<AtomicBool>);

impl Authorization {
    pub fn valid(&self, expires_at_ms: Option<u64>, now_ms: u64) -> bool {
        !self.0.load(Ordering::Acquire) && expires_at_ms.is_none_or(|end| now_ms < end)
    }
    pub fn revoke(&self) {
        self.0.store(true, Ordering::Release)
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Response {
    Private,
    Speak,
}

pub fn response(prefs: &Preferences, reviewed: bool) -> Response {
    if (prefs.behavior == "delegate" && reviewed)
        || (prefs.behavior == "participant"
            && (reviewed || matches!(prefs.pipeline.as_str(), "native" | "hybrid")))
    {
        Response::Speak
    } else {
        Response::Private
    }
}

#[derive(Default)]
pub struct Preview {
    pcm: Vec<u8>,
    first_ms: Option<u32>,
    clipped: usize,
}

pub struct Clip {
    pub pcm: Vec<u8>,
    pub first_ms: u32,
    pub duration_ms: u32,
    pub clipped: usize,
}

impl Preview {
    pub fn push(&mut self, samples: &[i16], elapsed_ms: u32) -> Result<(), &'static str> {
        if samples.is_empty() {
            return Ok(());
        }
        if samples.len() > (8_388_608 - self.pcm.len()) / 2 {
            return Err("Audio too long; shorten the sample");
        }
        self.first_ms.get_or_insert(elapsed_ms);
        self.clipped += samples.iter().filter(|s| s.unsigned_abs() >= 32767).count();
        self.pcm
            .extend(samples.iter().flat_map(|s| s.to_le_bytes()));
        Ok(())
    }
    pub fn finish(
        self,
        authorization: &Authorization,
        expires_at_ms: Option<u64>,
        now_ms: u64,
    ) -> Result<Clip, &'static str> {
        if !authorization.valid(expires_at_ms, now_ms) {
            return Err("Voice expired or revoked; re-import or enroll again");
        }
        let first_ms = self
            .first_ms
            .ok_or("No audio returned; verify the voice and account tier")?;
        Ok(Clip {
            duration_ms: (self.pcm.len() as u32).div_ceil(48),
            pcm: self.pcm,
            first_ms,
            clipped: self.clipped,
        })
    }
}
