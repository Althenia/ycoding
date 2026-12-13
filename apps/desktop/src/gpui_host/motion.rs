use std::{
    cell::Cell,
    rc::Rc,
    time::{Duration, Instant},
};

use gpui::{
    Animation, AnimationExt as _, AnyElement, App, Bounds, Div, Element, ElementId,
    GlobalElementId, InspectorElementId, IntoElement, LayoutId, ParentElement as _, Pixels,
    Styled as _, Window, ease_out_quint, pulsating_between, px,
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

struct Repeating {
    id: ElementId,
    element: AnyElement,
    interval: Duration,
    visible: Option<Rc<Cell<bool>>>,
}

impl Element for Repeating {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        (self.element.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        self.element.prepaint(window, cx);
    }

    fn paint(
        &mut self,
        id: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        self.element.paint(window, cx);
        if !bounds.intersects(&window.content_mask().bounds)
            || cx.reduce_motion()
            || self.visible.as_ref().is_some_and(|visible| !visible.get())
        {
            return;
        }
        let Some(id) = id else { return };
        window.with_element_state(id, |wake: Option<(Instant, gpui::Task<()>)>, window| {
            let now = cx.background_executor().now();
            if let Some(wake) = wake.filter(|(due, _)| *due > now) {
                return ((), wake);
            }
            let due = now + self.interval;
            let view = window.current_view();
            let task = window.spawn(cx, async move |cx| {
                loop {
                    let delay = due.saturating_duration_since(cx.background_executor().now());
                    if delay.is_zero() {
                        break;
                    }
                    cx.background_executor().timer(delay).await;
                }
                let _ = cx.update(|_, cx| cx.notify(view));
            });
            ((), (due, task))
        });
    }
}

fn repeating(
    id: ElementId,
    period: Duration,
    fps: f32,
    visible: Option<Rc<Cell<bool>>>,
    frame: impl FnOnce(f32) -> AnyElement,
) -> AnyElement {
    count();
    if let Some(delta) = loop_delta(period) {
        return frame(delta);
    }
    let samples = period.as_secs_f32() * fps;
    Repeating {
        id,
        visible,
        element: frame((phase(period) * samples).floor() / samples),
        interval: Duration::from_secs_f32(1. / fps),
    }
    .into_any()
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
    repeating(id, Duration::from_millis(1760), 15., None, move |delta| {
        match running {
            Some(color) => running_dot(dot, color, move || delta),
            None => dot.opacity(pulsating_between(0.45, 1.)(delta)),
        }
        .into_any_element()
    })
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
    initial
        .with_animation(
            id,
            Animation::new(Duration::from_millis(400)).with_max_fps(30.),
            move |_, delta| {
                if delta < 1. {
                    count();
                }
                frame(delta)
            },
        )
        .into_any_element()
}

pub(super) const PULSE_PERIOD: Duration = Duration::from_millis(2000);

pub(crate) fn pulse(
    id: ElementId,
    visible: Option<Rc<Cell<bool>>>,
    frame: impl FnOnce(f32) -> gpui::Canvas<()>,
) -> AnyElement {
    PULSING.set(PULSING.get() + 1);
    repeating(id, PULSE_PERIOD, 30., visible, |delta| {
        frame(delta).into_any_element()
    })
}

pub(crate) fn cycle<E: IntoElement>(
    id: ElementId,
    period: Duration,
    frame: impl FnOnce(f32) -> E,
) -> AnyElement {
    repeating(id, period, 30., None, |delta| {
        frame(delta).into_any_element()
    })
}

pub(crate) fn pulse_sheet(
    sheet: Div,
    id: ElementId,
    frame: impl FnOnce(Div, f32) -> Div,
) -> AnyElement {
    PULSING.set(PULSING.get() + 1);
    cycle(id, PULSE_PERIOD, |delta| frame(sheet, delta))
}

pub(crate) fn breath(delta: f32) -> f32 {
    0.5 - 0.5 * (delta * std::f32::consts::TAU).cos()
}

#[cfg(test)]
mod tests {
    use gpui::{Context, Render, Window, div, prelude::*, px, size};
    use std::{cell::Cell, rc::Rc, time::Duration};

    #[gpui::test]
    fn stream_performance_clipped_running_dots_sleep_until_visible(cx: &mut gpui::TestAppContext) {
        struct Row(Rc<Cell<usize>>, bool);
        impl Render for Row {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                self.0.set(self.0.get() + 1);
                div().size(px(40.)).relative().overflow_hidden().child(
                    div()
                        .absolute()
                        .top(px(if self.1 { 0. } else { 80. }))
                        .child(super::breathe(
                            div().size(px(8.)),
                            "dot".into(),
                            Some(0x123456),
                        )),
                )
            }
        }
        let frames = Rc::new(Cell::new(0));
        let window = cx.open_window(size(px(120.), px(120.)), |_, _| Row(frames.clone(), false));
        cx.run_until_parked();
        let initial = frames.get();
        assert!(initial > 0);
        cx.executor().advance_clock(Duration::from_millis(85));
        cx.run_until_parked();
        assert_eq!(
            frames.get(),
            initial,
            "fully clipped dot scheduled another frame"
        );
        window
            .update(cx, |row, _, cx| {
                row.1 = true;
                cx.notify();
            })
            .unwrap();
        cx.run_until_parked();
        let visible = frames.get();
        cx.executor().advance_clock(Duration::from_millis(85));
        cx.run_until_parked();
        assert!(frames.get() > visible, "visible dot stopped breathing");
    }
}
