use std::{cell::Cell, time::Duration};

use gpui::{
    Animation, AnimationExt as _, AnyElement, Div, ElementId, IntoElement, ParentElement as _,
    Styled as _, ease_out_quint, pulsating_between, px,
};

pub(crate) const QUICK: Duration = Duration::from_millis(140);
pub(crate) const TRAVEL: f32 = 4.;

thread_local! {
    #[cfg(feature = "visual-fixture")]
    static CLOCK: Cell<Option<Duration>> = const { Cell::new(None) };
    static RUNNING: Cell<usize> = const { Cell::new(0) };
    static PULSING: Cell<usize> = const { Cell::new(0) };
}

#[cfg(feature = "visual-fixture")]
pub(crate) fn set_clock(clock: Option<Duration>) {
    CLOCK.set(clock);
}

fn loop_delta(period: Duration) -> Option<f32> {
    #[cfg(feature = "visual-fixture")]
    {
        CLOCK
            .get()
            .map(|clock| (clock.as_secs_f64() / period.as_secs_f64()).fract() as f32)
    }
    #[cfg(not(feature = "visual-fixture"))]
    {
        let _ = period;
        None
    }
}

fn pulse_delta() -> Option<f32> {
    loop_delta(PULSE_PERIOD)
}

pub(crate) fn begin_frame() {
    RUNNING.set(0);
    PULSING.set(0);
}

#[cfg(any(test, feature = "visual-fixture"))]
pub(crate) fn running() -> usize {
    RUNNING.get()
}

#[cfg(any(test, feature = "visual-fixture"))]
pub(crate) fn pulsing() -> usize {
    PULSING.get()
}

/// The position within `period` of a loop that must stay continuous across renders: the
/// fixture clock when one is set, otherwise the wall clock.
pub(crate) fn phase(period: Duration) -> f32 {
    loop_delta(period).unwrap_or_else(|| {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default();
        (now.as_secs_f64() / period.as_secs_f64()).fract() as f32
    })
}

pub(crate) fn fade(
    initial: gpui::Canvas<()>,
    id: ElementId,
    duration: Duration,
    frame: impl Fn(f32) -> gpui::Canvas<()> + 'static,
) -> AnyElement {
    count();
    initial
        .with_animation(
            id,
            Animation::new(duration)
                .with_max_fps(30.)
                .with_easing(ease_out_quint()),
            move |_, delta| frame(delta),
        )
        .into_any_element()
}

pub(crate) fn count() {
    RUNNING.set(RUNNING.get() + 1);
}

pub(super) fn running_dot(dot: Div, color: u32, phase: impl Fn() -> f32 + 'static) -> Div {
    dot.relative().child(
        gpui::canvas(
            |_, _, _| (),
            move |bounds, (), window, _| {
                let delta = phase();
                let radius = bounds.size.width / 2.;
                let reach = px(5. * delta);
                let opacity = pulsating_between(0.45, 1.)(delta);
                window.paint_quad(gpui::quad(
                    bounds.dilate(reach),
                    radius + reach,
                    gpui::transparent_black(),
                    px(1.),
                    super::shell::alpha(color, 0.65 * (1. - delta) * (delta * 6.).min(1.)),
                    gpui::BorderStyle::Solid,
                ));
                window.paint_quad(gpui::quad(
                    bounds,
                    radius,
                    super::shell::alpha(color, opacity),
                    px(0.),
                    gpui::transparent_black(),
                    gpui::BorderStyle::Solid,
                ));
            },
        )
        .absolute()
        .inset_0(),
    )
}

pub(crate) fn breathe(dot: Div, id: ElementId, running: Option<u32>) -> AnyElement {
    count();
    let period = Duration::from_millis(1760);
    let frame = move |dot: Div, delta| match running {
        Some(color) => running_dot(dot, color, move || delta),
        None => dot.opacity(pulsating_between(0.45, 1.)(delta)),
    };
    if let Some(delta) = loop_delta(period) {
        return frame(dot, delta).into_any_element();
    }
    dot.with_animation(id, Animation::new(period).repeat().with_max_fps(15.), frame)
        .into_any_element()
}

pub(crate) fn enter(
    element: impl IntoElement + gpui::Styled + 'static,
    id: impl Into<ElementId>,
) -> AnyElement {
    if crate::gpui_view::frame_motion() {
        rise(element, id.into())
    } else {
        element.into_any_element()
    }
}

pub(super) fn rise(
    element: impl IntoElement + gpui::Styled + 'static,
    id: ElementId,
) -> AnyElement {
    element
        .with_animation(
            id,
            Animation::new(QUICK).with_easing(ease_out_quint()),
            move |element, delta| {
                if delta < 1. {
                    count();
                }
                element
                    .relative()
                    .top(gpui::px(TRAVEL * (1. - delta)))
                    .opacity(delta)
            },
        )
        .into_any_element()
}

pub(super) fn draw_in(
    initial: gpui::Canvas<()>,
    id: ElementId,
    frame: impl Fn(f32) -> gpui::Canvas<()> + 'static,
) -> AnyElement {
    count();
    initial
        .with_animation(
            id,
            Animation::new(Duration::from_millis(400)).with_max_fps(30.),
            move |_, delta| frame(delta),
        )
        .into_any_element()
}

pub(super) const PULSE_PERIOD: Duration = Duration::from_millis(2000);

pub(crate) fn pulse(
    initial: gpui::Canvas<()>,
    id: ElementId,
    frame: impl Fn(f32) -> gpui::Canvas<()> + 'static,
) -> AnyElement {
    count();
    PULSING.set(PULSING.get() + 1);
    if let Some(delta) = pulse_delta() {
        return frame(delta).into_any_element();
    }
    initial
        .with_animation(
            id,
            Animation::new(PULSE_PERIOD).repeat().with_max_fps(30.),
            move |_, delta| frame(delta),
        )
        .into_any_element()
}

pub(crate) fn cycle(
    initial: gpui::Canvas<()>,
    id: ElementId,
    period: Duration,
    frame: impl Fn(f32) -> gpui::Canvas<()> + 'static,
) -> AnyElement {
    count();
    if let Some(delta) = loop_delta(period) {
        return frame(delta).into_any_element();
    }
    initial
        .with_animation(
            id,
            Animation::new(period).repeat().with_max_fps(30.),
            move |_, delta| frame(delta),
        )
        .into_any_element()
}

pub(crate) fn pulse_sheet(
    sheet: Div,
    id: ElementId,
    frame: impl Fn(Div, f32) -> Div + 'static,
) -> AnyElement {
    count();
    PULSING.set(PULSING.get() + 1);
    if let Some(delta) = pulse_delta() {
        return frame(sheet, delta).into_any_element();
    }
    sheet
        .with_animation(
            id,
            Animation::new(PULSE_PERIOD).repeat().with_max_fps(30.),
            frame,
        )
        .into_any_element()
}

pub(crate) fn breath(delta: f32) -> f32 {
    0.5 - 0.5 * (delta * std::f32::consts::TAU).cos()
}
