use ycoding_client::atelier::{eval::State, spec::Value};

use super::motion::{CHANGE_MS, settle};

#[derive(Clone, Debug, PartialEq)]
struct Glide {
    from: State,
    to: State,
    started: f32,
    span: f32,
}

impl Glide {
    fn at(&self, now: f32) -> State {
        let progress = settle((now - self.started) / self.span);
        self.to
            .iter()
            .map(|(id, target)| {
                let value = match (self.from.get(id), target) {
                    (Some(Value::Number(from)), Value::Number(to)) => {
                        Value::Number(from + (to - from) * f64::from(progress))
                    }
                    _ => *target,
                };
                (id.clone(), value)
            })
            .collect()
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Presenter {
    shown: State,
    glide: Option<Glide>,
    hint: Option<f32>,
}

impl Presenter {
    pub fn hint(&mut self, span: f32) {
        self.hint = Some(span);
    }

    pub fn land(&mut self) {
        if let Some(glide) = self.glide.take() {
            self.shown = glide.to;
        }
        self.hint = None;
    }

    pub fn show(&mut self, target: &State, now: f32, animate: bool) -> (State, bool) {
        let hint = self.hint.take();
        if !animate || self.shown.is_empty() {
            self.glide = None;
            self.shown = target.clone();
            return (self.shown.clone(), false);
        }
        let moved = match &self.glide {
            Some(glide) => glide.to != *target,
            None => self.shown != *target,
        };
        if moved {
            let span = hint.unwrap_or(CHANGE_MS);
            self.glide = (span > 0.).then(|| Glide {
                from: self.shown.clone(),
                to: target.clone(),
                started: now,
                span,
            });
            if self.glide.is_none() {
                self.shown = target.clone();
            }
        }
        if let Some(glide) = &self.glide {
            if now - glide.started >= glide.span {
                self.shown = glide.to.clone();
                self.glide = None;
            } else {
                self.shown = glide.at(now);
            }
        }
        (self.shown.clone(), self.glide.is_some())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gpui_view::intelligent::motion::{KEY_MS, LIVE_MS, PREVIEW_MS};

    fn state(aperture: f64, rays: bool) -> State {
        State::from([
            ("aperture".to_owned(), Value::Number(aperture)),
            ("rays".to_owned(), Value::Bool(rays)),
        ])
    }

    fn aperture(state: &State) -> f64 {
        match state["aperture"] {
            Value::Number(value) => value,
            _ => panic!("aperture is a number"),
        }
    }

    fn started() -> Presenter {
        let mut presenter = Presenter::default();
        presenter.show(&state(2.8, false), 0., true);
        presenter
    }

    #[test]
    fn the_first_values_and_a_motion_off_session_appear_at_once() {
        let mut presenter = Presenter::default();
        assert_eq!(
            presenter.show(&state(2.8, false), 0., true),
            (state(2.8, false), false)
        );
        assert_eq!(
            presenter.show(&state(8., true), 10., false),
            (state(8., true), false)
        );
    }

    #[test]
    fn a_change_action_settles_numbers_over_420_ms_ahead_of_a_linear_ramp_and_toggles_switch_at_once()
     {
        let mut presenter = started();
        let (first, moving) = presenter.show(&state(8., true), 100., true);
        assert!(moving);
        assert_eq!(aperture(&first), 2.8);
        assert_eq!(first["rays"], Value::Bool(true));
        let (middle, moving) = presenter.show(&state(8., true), 100. + CHANGE_MS / 2., true);
        assert!(moving && aperture(&middle) > 2.8 + (8. - 2.8) / 2.);
        assert_eq!(
            presenter.show(&state(8., true), 100. + CHANGE_MS, true),
            (state(8., true), false)
        );
    }

    #[test]
    fn a_direct_input_follows_the_pointer_without_gliding() {
        let mut presenter = started();
        presenter.hint(0.);
        assert_eq!(
            presenter.show(&state(5.6, false), 50., true),
            (state(5.6, false), false)
        );
        presenter.hint(0.);
        assert_eq!(
            presenter.show(&state(4., false), 60., true),
            (state(4., false), false)
        );
    }

    #[test]
    fn a_change_in_flight_retargets_from_the_presented_values() {
        let mut presenter = started();
        presenter.show(&state(8., false), 0., true);
        let (middle, _) = presenter.show(&state(8., false), 200., true);
        let presented = aperture(&middle);
        let (next, moving) = presenter.show(&state(1.8, false), 200., true);
        assert!(moving);
        assert!((aperture(&next) - presented).abs() < 1e-9);
        let (later, _) = presenter.show(&state(1.8, false), 201., true);
        assert!((aperture(&later) - presented).abs() < 0.05);
        assert_eq!(
            presenter.show(&state(1.8, false), 200. + CHANGE_MS, true),
            (state(1.8, false), false)
        );
    }

    #[test]
    fn previews_and_the_return_to_live_keep_their_own_durations() {
        assert_eq!((PREVIEW_MS, LIVE_MS, KEY_MS), (580., 550., 200.));
        let mut presenter = started();
        presenter.hint(PREVIEW_MS);
        presenter.show(&state(8., false), 0., true);
        assert!(presenter.show(&state(8., false), PREVIEW_MS - 1., true).1);
        assert!(!presenter.show(&state(8., false), PREVIEW_MS, true).1);
        presenter.hint(LIVE_MS);
        presenter.show(&state(2.8, false), 1000., true);
        assert!(
            presenter
                .show(&state(2.8, false), 1000. + LIVE_MS - 1., true)
                .1
        );
        assert!(!presenter.show(&state(2.8, false), 1000. + LIVE_MS, true).1);
    }

    #[test]
    fn a_hint_serves_one_change_and_never_leaks_into_the_next() {
        let mut presenter = started();
        presenter.hint(0.);
        presenter.show(&state(2.8, false), 10., true);
        presenter.show(&state(8., false), 20., true);
        assert!(presenter.show(&state(8., false), 21., true).1);
    }

    #[test]
    fn landing_drops_a_glide_that_belongs_to_a_replaced_revision() {
        let mut presenter = started();
        presenter.show(&state(8., true), 0., true);
        presenter.land();
        assert_eq!(
            presenter.show(&state(8., true), 1., true),
            (state(8., true), false)
        );
    }

    #[test]
    fn turning_motion_off_in_flight_lands_on_the_target() {
        let mut presenter = started();
        presenter.show(&state(8., false), 0., true);
        assert_eq!(
            presenter.show(&state(8., false), 100., false),
            (state(8., false), false)
        );
    }
}
