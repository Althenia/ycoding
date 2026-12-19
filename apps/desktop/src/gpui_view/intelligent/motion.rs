use std::{sync::OnceLock, time::Instant};

use crate::presentation::tokens;

pub(crate) const MODEL_MS: f32 = 450.;
pub(crate) const CHANGE_MS: f32 = tokens::SETTLE_MS as f32;
pub(crate) const ASSEMBLE_MS: f32 = 740.;
pub(crate) const KEY_MS: f32 = 200.;
pub(crate) const PREVIEW_MS: f32 = 580.;
pub(crate) const LIVE_MS: f32 = 550.;

pub(crate) fn settle(progress: f32) -> f32 {
    1. - (1. - progress.clamp(0., 1.)).powf(3.5)
}

pub(crate) fn now_ms() -> f32 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_secs_f32() * 1000.
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Tween {
    from: f32,
    to: f32,
    started: f32,
    span: f32,
}

impl Tween {
    pub fn new(from: f32, to: f32, started: f32, span: f32) -> Self {
        Self {
            from,
            to,
            started,
            span,
        }
    }

    pub fn at(&self, now: f32) -> f32 {
        let progress = (now - self.started) / self.span;
        self.from + (self.to - self.from) * settle(progress)
    }

    pub fn target(&self) -> f32 {
        self.to
    }

    pub fn finished(&self, now: f32) -> bool {
        now - self.started >= self.span
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settle_runs_from_zero_to_one_and_leads_a_linear_ramp() {
        assert_eq!(settle(0.), 0.);
        assert_eq!(settle(1.), 1.);
        assert!(settle(0.2) > 0.2 && settle(0.5) > 0.5);
        assert_eq!(settle(2.), 1.);
    }

    #[test]
    fn each_event_keeps_its_own_duration() {
        assert_eq!(
            (MODEL_MS, CHANGE_MS, ASSEMBLE_MS, KEY_MS),
            (450., 420., 740., 200.)
        );
    }

    #[test]
    fn a_tween_ends_on_its_target_and_finishes_after_its_span() {
        let tween = Tween::new(0., 1., 100., ASSEMBLE_MS);
        assert_eq!(tween.at(100.), 0.);
        assert!(!tween.finished(100. + ASSEMBLE_MS - 1.));
        assert!(tween.finished(100. + ASSEMBLE_MS));
        assert_eq!(tween.at(100. + ASSEMBLE_MS), 1.);
    }
}
