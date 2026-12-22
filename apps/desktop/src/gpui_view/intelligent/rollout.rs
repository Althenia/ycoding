use gpui::{App, Div, Window, div, linear_color_stop, linear_gradient, prelude::*, px, rgb};
use ycoding_client::atelier::{
    detect_rollout_inputs,
    eval::State,
    rollout_schedule,
    spec::{Spec, Value},
};

use crate::{gpui_view::SceneProbe, presentation::ShellPalette, view::safe_text};

pub(super) fn panel_for_spec(
    key: &str,
    spec: &Spec,
    values: &State,
    palette: ShellPalette,
    window: &mut Window,
    cx: &mut App,
) -> Option<gpui::Stateful<Div>> {
    let (people_id, days_id) = detect_rollout_inputs(spec)?;
    let people = match values.get(&people_id)? {
        Value::Number(value) if value.is_finite() => value.round() as i64,
        _ => return None,
    };
    let days = match values.get(&days_id)? {
        Value::Number(value) if value.is_finite() => value.round() as i64,
        _ => return None,
    };
    let plan = rollout_schedule(people, days)?;
    let panel_id = format!("rollout-panel-{key}");
    let now = super::motion::now_ms();
    let animate = crate::gpui_view::frame_motion();
    let bars = plan
        .cumulative
        .iter()
        .enumerate()
        .map(|(index, total)| {
            let day = index + 1;
            let bar_id = format!("rollout-day-{key}-{day}");
            let fill_id = format!("rollout-fill-{key}-{day}");
            let target = 138. * 0.88 * *total as f32 / plan.people as f32;
            let motion =
                window.use_keyed_state(format!("rollout-height-{key}-{day}"), cx, |_, _| {
                    BarHeight::still(target, now)
                });
            let height = motion.update(cx, |bar, _| bar.change(target, now, animate));
            if height != target {
                window.request_animation_frame();
            }
            let day_label = format!(
                "Day {day}: {} invitations, {total} total",
                plan.daily[index]
            );
            div()
                .id(bar_id.clone())
                .scene_probe(&bar_id)
                .scene_probe(&format!("{bar_id}={day_label}"))
                .debug_selector(move || bar_id.clone())
                .role(gpui::Role::ListItem)
                .aria_label(day_label)
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .h_full()
                .items_center()
                .justify_end()
                .child(
                    div()
                        .id(fill_id.clone())
                        .debug_selector(move || fill_id.clone())
                        .w_full()
                        .flex_none()
                        .h(px(height))
                        .rounded_t(px(4.))
                        .rounded_b(px(1.))
                        .bg(linear_gradient(
                            158.,
                            linear_color_stop(rgb(0x74deb8), 0.),
                            linear_color_stop(rgb(0x4a9c99), 1.),
                        )),
                )
                .child(
                    div()
                        .text_size(px(11.))
                        .line_height(px(16.))
                        .text_color(rgb(palette.secondary_ink))
                        .child(day.to_string()),
                )
        })
        .collect::<Vec<_>>();

    Some(
        div()
            .id(panel_id.clone())
            .scene_probe(&panel_id)
            .debug_selector(move || panel_id.clone())
            .flex()
            .flex_col()
            .gap_2()
            .w_full()
            .flex_none()
            .child(
                div()
                    .text_size(px(16.))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(rgb(palette.ink))
                    .child(safe_text(&plan.summary)),
            )
            .child(
                div()
                    .text_size(px(13.))
                    .text_color(rgb(palette.secondary_ink))
                    .child("Total invited"),
            )
            .child(
                div()
                    .id(format!("rollout-bars-{key}"))
                    .role(gpui::Role::List)
                    .aria_label("Cumulative invitations")
                    .flex()
                    .items_end()
                    .gap(px(5.))
                    .h(px(138.))
                    .flex_none()
                    .children(bars),
            ),
    )
}

struct BarHeight {
    from: f32,
    target: f32,
    start: f32,
}

impl BarHeight {
    fn still(target: f32, now: f32) -> Self {
        Self {
            from: target,
            target,
            start: now,
        }
    }

    fn change(&mut self, target: f32, now: f32, animate: bool) -> f32 {
        if !animate {
            *self = Self::still(target, now);
            return target;
        }
        let progress = (now - self.start) / 230.;
        let current = if progress >= 1. || self.from == self.target {
            self.target
        } else {
            self.from
                + (self.target - self.from)
                    * crate::presentation::ease([0.2, 0.82, 0.26, 1.], progress)
        };
        if self.target != target {
            *self = Self {
                from: current,
                target,
                start: now,
            };
        }
        current
    }
}
