use std::{
    cell::Cell,
    rc::Rc,
    time::{Duration, Instant},
};

use gpui::{
    Animation, AnimationExt as _, AnyElement, App, Bounds, Div, Element, ElementId,
    GlobalElementId, InspectorElementId, IntoElement, LayoutId, ParentElement as _, Pixels,
    Styled as _, Window, ease_out_quint, linear_color_stop, linear_gradient, point,
    pulsating_between, px,
};

use gpui::prelude::FluentBuilder as _;

use crate::presentation::{ShellPalette, spring, tokens};

pub(crate) const QUICK: Duration = Duration::from_millis(tokens::QUICK_MS);
pub(crate) const TRAVEL: f32 = 4.;
pub(crate) const BASE: Duration = Duration::from_millis(tokens::BASE_MS);
pub(crate) const VIEW_TRAVEL: f32 = 12.;
pub(crate) const PANEL_TRAVEL: f32 = 16.;

const STAGGER: f32 = 20.;
const STAGGER_ROWS: usize = 8;

fn settle<E: IntoElement + gpui::Styled + 'static>(
    element: E,
    id: ElementId,
    (duration, curve): (Duration, Option<[f32; 4]>),
    frame: impl Fn(E, f32) -> E + 'static,
) -> AnyElement {
    if !crate::gpui_view::frame_motion() {
        return frame(element, 1.).into_any_element();
    }
    element
        .with_animation(
            id,
            Animation::new(duration).with_easing(move |time| match curve {
                Some(curve) => crate::presentation::ease(curve, time),
                None => ease_out_quint()(time),
            }),
            move |element, delta| {
                if delta < 1. {
                    count();
                }
                frame(element, delta)
            },
        )
        .into_any_element()
}

pub(super) fn directory(
    element: impl IntoElement + gpui::Styled + 'static,
    width: f32,
    height: f32,
) -> AnyElement {
    settle(
        element,
        "screen-index-enter".into(),
        (Duration::from_millis(200), Some([0.2, 0.82, 0.26, 1.])),
        move |element, progress| {
            let scale = 0.969 + 0.031 * progress;
            element
                .w(px(width * scale))
                .h(px(height * scale))
                .top(px(4. * (1. - progress)))
                .opacity(progress)
        },
    )
}

const STANDARD: (Duration, Option<[f32; 4]>) = (BASE, None);

/// An incoming Board, Focus or Timeline surface: 330ms on the reference curve, or 390ms on the
/// shared-viewer curve while a viewer crosses the views. The caller keys `id` by the view
/// transition so a settled surface never replays.
pub(crate) fn view_in(
    element: impl IntoElement + gpui::Styled + 'static,
    id: impl Into<ElementId>,
    from: (f32, f32),
    viewer: bool,
) -> AnyElement {
    let timing = if viewer {
        (
            Duration::from_millis(tokens::VIEWER_MS),
            Some(tokens::VIEWER_CURVE),
        )
    } else {
        (
            Duration::from_millis(tokens::CONTENT_MS),
            Some(tokens::REFERENCE_CURVE),
        )
    };
    settle(element, id.into(), timing, move |element, delta| {
        let rest = 1. - delta;
        element
            .relative()
            .left(px(from.0 * rest))
            .top(px(from.1 * rest))
            .opacity(delta)
    })
}

pub(crate) fn place_in(
    element: impl IntoElement + gpui::Styled + 'static,
    id: impl Into<ElementId>,
    at: (f32, f32),
    from: (f32, f32),
) -> AnyElement {
    settle(element, id.into(), STANDARD, move |element, delta| {
        let rest = 1. - delta;
        element
            .left(px(at.0 + from.0 * rest))
            .top(px(at.1 + from.1 * rest))
            .opacity(delta)
    })
}

pub(crate) fn row_in(
    element: impl IntoElement + gpui::Styled + 'static,
    id: impl Into<ElementId>,
    index: usize,
) -> AnyElement {
    if !crate::gpui_view::frame_motion() {
        return element.into_any_element();
    }
    let quick = QUICK.as_millis() as f32;
    let lead = index.min(STAGGER_ROWS) as f32 * STAGGER;
    let total = lead + quick;
    element
        .with_animation(
            id.into(),
            Animation::new(Duration::from_millis(total as u64)),
            move |element, delta| {
                if delta < 1. {
                    count();
                }
                let local = ease_out_quint()(((delta * total - lead) / quick).clamp(0., 1.));
                element
                    .relative()
                    .top(px(TRAVEL * (1. - local)))
                    .opacity(local)
            },
        )
        .into_any_element()
}

const SPRING: Duration = Duration::from_millis(tokens::SPRING_MS);
const SETTLE: Duration = Duration::from_millis(tokens::SETTLE_MS);
const SHIMMER: Duration = Duration::from_millis(tokens::SHIMMER_MS);
const RISE: f32 = 6.;
const SHAKE: f32 = 4.;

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

pub(crate) fn enter_nth(
    element: impl IntoElement + gpui::Styled + 'static,
    id: impl Into<ElementId>,
    index: usize,
) -> AnyElement {
    if crate::gpui_view::frame_motion() {
        rise_after(element, id.into(), stagger(index))
    } else {
        element.into_any_element()
    }
}

pub(crate) fn stagger(index: usize) -> Duration {
    Duration::from_millis(tokens::STAGGER_MS) * index.min(tokens::STAGGER_LIMIT) as u32
}

pub(super) fn rise(
    element: impl IntoElement + gpui::Styled + 'static,
    id: ElementId,
) -> AnyElement {
    rise_after(element, id, Duration::ZERO)
}

fn rise_after(
    element: impl IntoElement + gpui::Styled + 'static,
    id: ElementId,
    delay: Duration,
) -> AnyElement {
    let total = SPRING + delay;
    let lead = delay.as_secs_f32() / total.as_secs_f32();
    element
        .with_animation(id, Animation::new(total), move |element, delta| {
            if delta < 1. {
                count();
            }
            let local = ((delta - lead) / (1. - lead)).clamp(0., 1.);
            element
                .relative()
                .top(px(RISE * (1. - spring(local))))
                .opacity((local * 2.5).min(1.))
        })
        .into_any_element()
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Settle {
    Success,
    Failure,
    Attention,
}

impl Settle {
    fn tone(self, palette: ShellPalette) -> u32 {
        match self {
            Self::Success => palette.success_graphic,
            Self::Failure => palette.danger_graphic,
            Self::Attention => palette.warning_graphic,
        }
    }
}

pub(crate) fn feedback<E: IntoElement + gpui::Styled + gpui::ParentElement + 'static>(
    element: E,
    key: impl Into<ElementId>,
    outcome: Settle,
    palette: ShellPalette,
    radius: f32,
) -> AnyElement {
    let tone = outcome.tone(palette);
    let ring = move |reach: f32, width: f32, opacity: f32| {
        gpui::canvas(
            |_, _, _| (),
            move |bounds, (), window, _| {
                window.paint_quad(gpui::quad(
                    bounds.dilate(px(reach)),
                    px(radius + reach),
                    gpui::transparent_black(),
                    px(width),
                    super::shell::alpha(tone, opacity),
                    gpui::BorderStyle::Solid,
                ));
            },
        )
        .absolute()
        .inset_0()
    };
    if !crate::gpui_view::frame_motion() {
        return element
            .relative()
            .when(outcome != Settle::Success, |element| {
                element.child(ring(0., 1., 1.))
            })
            .into_any_element();
    }
    element
        .relative()
        .with_animation(key, Animation::new(SETTLE), move |element, delta| {
            if delta >= 1. {
                return element;
            }
            count();
            let fade = 1. - delta;
            match outcome {
                Settle::Success => element.child(ring(1. + 7. * spring(delta), 1.5, fade)),
                Settle::Attention => element
                    .child(ring(2. + 8. * delta, 2., 0.7 * fade))
                    .child(ring(1. + 3. * delta, 1., fade)),
                Settle::Failure => {
                    let swing = (delta * 2. * std::f32::consts::TAU).sin() * SHAKE * fade;
                    element.left(px(swing)).child(ring(0., 1., fade))
                }
            }
        })
        .into_any_element()
}

pub(crate) fn shimmer(
    id: impl Into<ElementId>,
    width: Pixels,
    palette: ShellPalette,
) -> AnyElement {
    let bar = gpui::div()
        .flex_none()
        .w(width)
        .h(px(8.))
        .rounded_full()
        .bg(gpui::rgb(palette.hover));
    if !crate::gpui_view::frame_motion() {
        return bar.into_any_element();
    }
    let shine = super::shell::alpha(palette.ink, 0.16);
    let clear = super::shell::alpha(palette.ink, 0.);
    cycle(id.into(), SHIMMER, move |delta| {
        bar.child(
            gpui::canvas(
                |_, _, _| (),
                move |bounds, (), window, _| {
                    let band = bounds.size.width * 0.45;
                    let left = bounds.origin.x - band + (bounds.size.width + band) * delta;
                    let sweep = Bounds::new(
                        point(left, bounds.origin.y),
                        gpui::size(band, bounds.size.height),
                    );
                    window.with_content_mask(Some(gpui::ContentMask { bounds }), |window| {
                        for (half, from, to) in [(0., clear, shine), (0.5, shine, clear)] {
                            let piece = Bounds::new(
                                point(sweep.origin.x + band * half, sweep.origin.y),
                                gpui::size(band * 0.5, sweep.size.height),
                            );
                            window.paint_quad(gpui::quad(
                                piece,
                                px(0.),
                                linear_gradient(
                                    90.,
                                    linear_color_stop(from, 0.),
                                    linear_color_stop(to, 1.),
                                ),
                                px(0.),
                                gpui::transparent_black(),
                                gpui::BorderStyle::Solid,
                            ));
                        }
                    });
                },
            )
            .absolute()
            .inset_0(),
        )
        .relative()
        .overflow_hidden()
    })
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

pub(crate) struct Glide {
    shown: Rc<Cell<f32>>,
    shown_second: Rc<Cell<f32>>,
    from: Cell<f32>,
    from_second: Cell<f32>,
    target: Cell<f32>,
    generation: Cell<u64>,
}

pub(crate) struct GlideFrame {
    shown: Rc<Cell<f32>>,
    shown_second: Rc<Cell<f32>>,
    from: f32,
    from_second: f32,
    target: f32,
    generation: u64,
    moving: bool,
}

impl Glide {
    pub(crate) fn new(value: f32) -> Self {
        Self {
            shown: Rc::new(Cell::new(value)),
            shown_second: Rc::new(Cell::new(value)),
            from: Cell::new(value),
            from_second: Cell::new(value),
            target: Cell::new(value),
            generation: Cell::new(0),
        }
    }

    pub(crate) fn toward(&self, target: f32) -> GlideFrame {
        let motion = crate::gpui_view::frame_motion();
        if target != self.target.get() {
            self.from.set(self.shown.get());
            self.from_second.set(self.shown_second.get());
            self.target.set(target);
            self.generation.set(self.generation.get() + 1);
        }
        if !motion {
            self.shown.set(target);
            self.shown_second.set(target);
        }
        GlideFrame {
            shown: self.shown.clone(),
            shown_second: self.shown_second.clone(),
            from: self.from.get(),
            from_second: self.from_second.get(),
            target,
            generation: self.generation.get(),
            moving: motion && (self.shown.get() != target || self.shown_second.get() != target),
        }
    }
}

impl GlideFrame {
    pub(crate) fn moving(&self) -> bool {
        self.moving
    }

    pub(crate) fn apply<E: IntoElement + 'static>(
        &self,
        element: E,
        id: &'static str,
        span: Duration,
        frame: impl Fn(E, f32) -> E + 'static,
    ) -> AnyElement {
        self.apply_timed(element, id, (span, None), frame)
    }

    pub(crate) fn apply_timed<E: IntoElement + 'static>(
        &self,
        element: E,
        id: &'static str,
        (span, curve): (Duration, Option<[f32; 4]>),
        frame: impl Fn(E, f32) -> E + 'static,
    ) -> AnyElement {
        if !self.moving {
            return frame(element, self.target).into_any_element();
        }
        let (from, target, shown) = (self.from, self.target, self.shown.clone());
        let shown_second = self.shown_second.clone();
        element
            .with_animation(
                ElementId::NamedInteger(id.into(), self.generation),
                Animation::new(span).with_easing(move |time| match curve {
                    Some(curve) => crate::presentation::ease(curve, time),
                    None => ease_out_quint()(time),
                }),
                move |element, delta| {
                    let value = if delta >= 1. {
                        target
                    } else {
                        count();
                        from + (target - from) * delta
                    };
                    shown.set(value);
                    shown_second.set(value);
                    frame(element, value)
                },
            )
            .into_any_element()
    }

    pub(crate) fn apply_split<E: IntoElement + 'static>(
        &self,
        element: E,
        id: &'static str,
        (span, second_span): (Duration, Duration),
        curve: [f32; 4],
        frame: impl Fn(E, f32, f32) -> E + 'static,
    ) -> AnyElement {
        if !self.moving {
            return frame(element, self.target, self.target).into_any_element();
        }
        let (from, from_second, target) = (self.from, self.from_second, self.target);
        let (shown, shown_second) = (self.shown.clone(), self.shown_second.clone());
        let spans = (
            span.as_secs_f32() * 1000.,
            second_span.as_secs_f32() * 1000.,
        );
        element
            .with_animation(
                ElementId::NamedInteger(id.into(), self.generation),
                Animation::new(span.max(second_span)),
                move |element, time| {
                    let (first, second) = if time >= 1. {
                        (target, target)
                    } else {
                        count();
                        let (first, second) = split_progress(time, spans, curve);
                        (
                            from + (target - from) * first,
                            from_second + (target - from_second) * second,
                        )
                    };
                    shown.set(first);
                    shown_second.set(second);
                    frame(element, first, second)
                },
            )
            .into_any_element()
    }
}

/// Eased progress of two tracks that share one clock: `time` runs 0 to 1 over the longer span and each track
/// finishes when its own span has passed.
pub(crate) fn split_progress(
    time: f32,
    (span, second_span): (f32, f32),
    curve: [f32; 4],
) -> (f32, f32) {
    let time = if time.is_nan() {
        0.
    } else {
        time.clamp(0., 1.)
    };
    let total = span.max(second_span);
    let track = |span: f32| {
        if span <= 0. {
            1.
        } else {
            crate::presentation::ease(curve, (time * total / span).min(1.))
        }
    };
    (track(span), track(second_span))
}

#[derive(Default)]
pub(crate) struct Reveals {
    scope: std::cell::RefCell<Option<String>>,
    seen: std::cell::RefCell<std::collections::HashSet<String>>,
    landing: Rc<std::cell::RefCell<std::collections::HashSet<String>>>,
}

impl Reveals {
    pub(crate) fn settle_scope<'a>(&self, scope: &str, ids: impl IntoIterator<Item = &'a str>) {
        if self.scope.borrow().as_deref() == Some(scope) {
            return;
        }
        self.scope.replace(Some(scope.to_owned()));
        self.landing.borrow_mut().clear();
        self.seen
            .replace(ids.into_iter().map(str::to_owned).collect());
    }

    pub(crate) fn reveal(
        &self,
        element: impl IntoElement + gpui::Styled + 'static,
        id: &str,
        index: usize,
    ) -> AnyElement {
        let fresh = self.seen.borrow_mut().insert(id.to_owned());
        if fresh {
            self.landing.borrow_mut().insert(id.to_owned());
        }
        if !self.landing.borrow().contains(id) || !crate::gpui_view::frame_motion() {
            self.landing.borrow_mut().remove(id);
            return element.into_any_element();
        }
        let landing = self.landing.clone();
        let key = id.to_owned();
        let total = SPRING + stagger(index);
        let lead = stagger(index).as_secs_f32() / total.as_secs_f32();
        element
            .with_animation(
                ElementId::Name(format!("reveal-{id}").into()),
                Animation::new(total),
                move |element, delta| {
                    if delta < 1. {
                        count();
                    } else {
                        landing.borrow_mut().remove(&key);
                    }
                    let local = ((delta - lead) / (1. - lead)).clamp(0., 1.);
                    element
                        .relative()
                        .top(px(RISE * (1. - spring(local))))
                        .opacity((local * 2.5).min(1.))
                },
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use gpui::{Context, Render, Window, div, prelude::*, px, size};
    use std::{cell::Cell, rc::Rc, time::Duration};

    struct Slider {
        glide: super::Glide,
        target: f32,
        motion: bool,
    }

    impl Render for Slider {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            crate::gpui_view::begin_frame(
                crate::presentation::shell_palette("dark", true),
                self.motion,
            );
            super::begin_frame();
            div().relative().size(px(300.)).child(
                self.glide.toward(self.target).apply(
                    div()
                        .debug_selector(|| "knob".into())
                        .absolute()
                        .top_0()
                        .size(px(10.)),
                    "knob",
                    super::BASE,
                    |knob, value| knob.left(px(value)),
                ),
            )
        }
    }

    fn slider(cx: &mut gpui::TestAppContext, motion: bool) -> gpui::WindowHandle<Slider> {
        let window = cx.open_window(size(px(320.), px(320.)), |_, _| Slider {
            glide: super::Glide::new(0.),
            target: 0.,
            motion,
        });
        cx.run_until_parked();
        window
    }

    fn knob(window: &gpui::WindowHandle<Slider>, cx: &mut gpui::TestAppContext) -> f32 {
        let mut visual = gpui::VisualTestContext::from_window((*window).into(), cx);
        f32::from(visual.debug_bounds("knob").expect("knob").left())
    }

    fn aim(window: &gpui::WindowHandle<Slider>, cx: &mut gpui::TestAppContext, target: f32) {
        window
            .update(cx, |view, _, cx| {
                view.target = target;
                cx.notify();
            })
            .unwrap();
        cx.run_until_parked();
    }

    fn tick(window: &gpui::WindowHandle<Slider>, cx: &mut gpui::TestAppContext, ms: u64) {
        cx.executor().advance_clock(Duration::from_millis(ms));
        window
            .update(cx, |_, window, cx| window.simulate_next_frame(cx))
            .ok();
        cx.run_until_parked();
    }

    #[gpui::test]
    fn glide_reversal_mid_flight_starts_from_the_presented_value(cx: &mut gpui::TestAppContext) {
        let window = slider(cx, true);
        aim(&window, cx, 200.);
        tick(&window, cx, 20);
        tick(&window, cx, 40);
        let middle = knob(&window, cx);
        assert!(
            middle > 20. && middle < 200.,
            "the knob is mid-flight at 60 ms: {middle}"
        );
        aim(&window, cx, 0.);
        let resumed = knob(&window, cx);
        assert!(
            (resumed - middle).abs() < 1.,
            "a reversal starts where the knob was ({middle}), not at an end: {resumed}"
        );
        let mut previous = resumed;
        for _ in 0..14 {
            tick(&window, cx, 20);
            let now = knob(&window, cx);
            assert!(
                now <= previous,
                "the reversal never turns back: {previous} → {now}"
            );
            previous = now;
        }
        assert_eq!(previous, 0., "the reversal settles at its new target");
        aim(&window, cx, 0.);
        tick(&window, cx, 300);
        assert_eq!(super::running(), 0, "a settled glide asks for no frames");
    }

    #[gpui::test]
    fn glide_with_animations_off_jumps_to_the_target_at_once(cx: &mut gpui::TestAppContext) {
        let window = slider(cx, false);
        aim(&window, cx, 120.);
        assert_eq!(knob(&window, cx), 120.);
        aim(&window, cx, 40.);
        assert_eq!(knob(&window, cx), 40.);
        assert_eq!(super::running(), 0);
    }

    #[test]
    fn split_progress_finishes_the_shorter_track_first_on_one_curve() {
        let curve = crate::presentation::tokens::REFERENCE_CURVE;
        let spans = (380., 280.);
        assert_eq!(super::split_progress(0., spans, curve), (0., 0.));
        assert_eq!(super::split_progress(1., spans, curve), (1., 1.));
        let (long, short) = super::split_progress(280. / 380., spans, curve);
        assert!(
            short > 0.9999,
            "the 280 ms track is done at 280 ms: {short}"
        );
        assert!(
            long < 1.,
            "the 380 ms track is still moving at 280 ms: {long}"
        );
        let (long, short) = super::split_progress(0.5, spans, curve);
        assert!(short > long, "the shorter track leads: {short} vs {long}");
        let (same_long, same_short) = super::split_progress(0.5, (380., 380.), curve);
        assert_eq!(same_long, same_short, "equal spans move together");
        assert_eq!(super::split_progress(0.3, (380., 0.), curve).1, 1.);
        assert_eq!(super::split_progress(f32::NAN, spans, curve), (0., 0.));
    }

    struct Tabs {
        glide: super::Glide,
        target: f32,
        motion: bool,
    }

    impl Render for Tabs {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            crate::gpui_view::begin_frame(
                crate::presentation::shell_palette("dark", true),
                self.motion,
            );
            super::begin_frame();
            div().relative().size(px(400.)).child(
                self.glide.toward(self.target).apply_split(
                    div()
                        .debug_selector(|| "pill".into())
                        .absolute()
                        .top_0()
                        .h(px(4.)),
                    "pill",
                    (Duration::from_millis(380), Duration::from_millis(280)),
                    crate::presentation::tokens::REFERENCE_CURVE,
                    |pill, position, width| pill.left(px(position)).w(px(10. + width)),
                ),
            )
        }
    }

    fn tabs(cx: &mut gpui::TestAppContext, motion: bool) -> gpui::WindowHandle<Tabs> {
        let window = cx.open_window(size(px(420.), px(420.)), |_, _| Tabs {
            glide: super::Glide::new(0.),
            target: 0.,
            motion,
        });
        cx.run_until_parked();
        window
    }

    fn pill(window: &gpui::WindowHandle<Tabs>, cx: &mut gpui::TestAppContext) -> (f32, f32) {
        let mut visual = gpui::VisualTestContext::from_window((*window).into(), cx);
        let bounds = visual.debug_bounds("pill").expect("pill");
        (f32::from(bounds.left()), f32::from(bounds.size.width) - 10.)
    }

    fn steer(window: &gpui::WindowHandle<Tabs>, cx: &mut gpui::TestAppContext, target: f32) {
        window
            .update(cx, |view, _, cx| {
                view.target = target;
                cx.notify();
            })
            .unwrap();
        cx.run_until_parked();
    }

    fn pass(window: &gpui::WindowHandle<Tabs>, cx: &mut gpui::TestAppContext, ms: u64) {
        cx.executor().advance_clock(Duration::from_millis(ms));
        window
            .update(cx, |_, window, cx| window.simulate_next_frame(cx))
            .ok();
        cx.run_until_parked();
    }

    #[gpui::test]
    fn split_glide_settles_the_width_at_280_ms_and_the_position_at_380_ms(
        cx: &mut gpui::TestAppContext,
    ) {
        let window = tabs(cx, true);
        steer(&window, cx, 200.);
        pass(&window, cx, 150);
        pass(&window, cx, 150);
        let (position, width) = pill(&window, cx);
        assert!(
            (width - 200.).abs() < 1.,
            "the width has settled at 300 ms: {width}"
        );
        assert!(
            position > 20. && position < 199.9,
            "the position is still moving at 300 ms: {position}"
        );
        pass(&window, cx, 100);
        assert_eq!(pill(&window, cx), (200., 200.));
        pass(&window, cx, 300);
        assert_eq!(
            super::running(),
            0,
            "a settled split glide asks for no frames"
        );
    }

    #[gpui::test]
    fn split_glide_reversal_resumes_both_tracks_from_what_was_shown(cx: &mut gpui::TestAppContext) {
        let window = tabs(cx, true);
        steer(&window, cx, 200.);
        pass(&window, cx, 100);
        let (position, width) = pill(&window, cx);
        assert!(
            position > 0. && width > position,
            "the width leads: {position} {width}"
        );
        steer(&window, cx, 0.);
        let (resumed_position, resumed_width) = pill(&window, cx);
        assert!((resumed_position - position).abs() < 1.);
        assert!((resumed_width - width).abs() < 1.);
        let (mut last_position, mut last_width) = (resumed_position, resumed_width);
        for _ in 0..20 {
            pass(&window, cx, 20);
            let (now_position, now_width) = pill(&window, cx);
            assert!(now_position <= last_position && now_width <= last_width);
            (last_position, last_width) = (now_position, now_width);
        }
        assert_eq!((last_position, last_width), (0., 0.));
    }

    #[gpui::test]
    fn split_glide_with_animations_off_or_an_unchanged_target_does_not_animate(
        cx: &mut gpui::TestAppContext,
    ) {
        let still = tabs(cx, false);
        steer(&still, cx, 120.);
        assert_eq!(pill(&still, cx), (120., 120.));
        assert_eq!(super::running(), 0);
        let steady = tabs(cx, true);
        steer(&steady, cx, 0.);
        pass(&steady, cx, 50);
        assert_eq!(pill(&steady, cx), (0., 0.));
        assert_eq!(
            super::running(),
            0,
            "an unchanged target asks for no frames"
        );
    }

    struct Revealing {
        reveals: super::Reveals,
        scope: &'static str,
        rows: Vec<&'static str>,
        shown: bool,
        animating: Rc<Cell<usize>>,
    }

    impl Render for Revealing {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            crate::gpui_view::begin_frame(crate::presentation::shell_palette("dark", true), true);
            super::begin_frame();
            self.reveals
                .settle_scope(self.scope, self.rows.iter().copied());
            let animating = self.animating.clone();
            let rows = self.rows.clone();
            div()
                .size(px(200.))
                .when(self.shown, |page| {
                    page.children(rows.iter().enumerate().map(|(index, id)| {
                        self.reveals.reveal(div().h(px(10.)).w(px(40.)), id, index)
                    }))
                })
                .child(gpui::canvas(
                    |_, _, _| (),
                    move |_, (), _, _| animating.set(super::running()),
                ))
        }
    }

    fn update(
        window: &gpui::WindowHandle<Revealing>,
        cx: &mut gpui::TestAppContext,
        change: impl FnOnce(&mut Revealing),
    ) -> usize {
        window
            .update(cx, |view, _, cx| {
                change(view);
                cx.notify();
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(cx, |view, _, _| view.animating.get())
            .unwrap()
    }

    #[gpui::test]
    fn reveal_plays_once_for_new_blocks_and_never_for_restored_history(
        cx: &mut gpui::TestAppContext,
    ) {
        let animating = Rc::new(Cell::new(usize::MAX));
        let window = cx.open_window(size(px(240.), px(240.)), |_, _| Revealing {
            reveals: super::Reveals::default(),
            scope: "ses_a",
            rows: vec!["old-1", "old-2"],
            shown: true,
            animating: animating.clone(),
        });
        cx.run_until_parked();
        assert_eq!(animating.get(), 0, "restored history appears settled");
        assert!(
            update(&window, cx, |view| view.rows.push("new")) > 0,
            "a newly committed block rises in"
        );
        cx.executor().advance_clock(Duration::from_millis(1000));
        assert_eq!(update(&window, cx, |_| {}), 0, "the reveal settles");
        assert_eq!(update(&window, cx, |view| view.shown = false), 0);
        assert_eq!(
            update(&window, cx, |view| view.shown = true),
            0,
            "returning to the view never replays a revealed block"
        );
        assert_eq!(
            update(&window, cx, |view| {
                view.scope = "ses_b";
                view.rows = vec!["other-1", "other-2"];
            }),
            0,
            "opening another Session restores its history without motion"
        );
    }

    struct Stage {
        frames: Rc<Cell<usize>>,
        animate: bool,
        rows: usize,
    }

    impl Render for Stage {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            self.frames.set(self.frames.get() + 1);
            crate::gpui_view::begin_frame(
                crate::presentation::shell_palette("dark", true),
                self.animate,
            );
            let probe = |name: &'static str| {
                div()
                    .debug_selector(move || name.into())
                    .h(px(20.))
                    .w(px(80.))
            };
            div()
                .relative()
                .size_full()
                .flex()
                .flex_col()
                .child(super::place_in(
                    probe("floating").absolute(),
                    "floating",
                    (200., 10.),
                    (0., super::TRAVEL),
                ))
                .child(probe("sibling-above"))
                .child(super::view_in(
                    probe("view"),
                    "view",
                    (super::VIEW_TRAVEL, 0.),
                    false,
                ))
                .child(super::view_in(
                    probe("panel"),
                    "panel",
                    (0., super::PANEL_TRAVEL),
                    true,
                ))
                .children((0..self.rows).map(|index| {
                    super::row_in(
                        div()
                            .debug_selector(move || format!("row-{index}"))
                            .h(px(20.))
                            .w(px(80.)),
                        ("row", index),
                        index,
                    )
                }))
                .child(probe("sibling-below"))
        }
    }

    fn stage(
        cx: &mut gpui::TestAppContext,
        animate: bool,
    ) -> (Rc<Cell<usize>>, &mut gpui::VisualTestContext) {
        let frames = Rc::new(Cell::new(0));
        let counter = frames.clone();
        let (_, cx) = cx.add_window_view(move |_, _| Stage {
            frames: counter,
            animate,
            rows: 10,
        });
        (frames, cx)
    }

    fn at(cx: &mut gpui::VisualTestContext, name: &'static str) -> gpui::Bounds<gpui::Pixels> {
        cx.debug_bounds(name)
            .unwrap_or_else(|| panic!("{name} missing"))
    }

    fn step(cx: &mut gpui::VisualTestContext, ms: u64) -> usize {
        cx.executor().advance_clock(Duration::from_millis(ms));
        let frames = cx.update(|window, cx| window.simulate_next_frame(cx));
        cx.run_until_parked();
        frames
    }

    fn row(index: usize) -> &'static str {
        [
            "row-0", "row-1", "row-2", "row-3", "row-4", "row-5", "row-6", "row-7", "row-8",
            "row-9",
        ][index]
    }

    #[gpui::test]
    fn choreography_slides_and_fades_in_without_moving_neighbours(cx: &mut gpui::TestAppContext) {
        let (frames, cx) = stage(cx, true);
        cx.run_until_parked();
        let (above, below) = (at(cx, "sibling-above"), at(cx, "sibling-below"));
        let start = (at(cx, "view").left(), at(cx, "panel").top());
        let floating = at(cx, "floating").origin;
        assert!(
            floating.y > px(10.),
            "a floating panel rises into place: {floating:?}"
        );
        let mut previous = start;
        let mut samples = Vec::new();
        for _ in 0..20 {
            step(cx, 20);
            let now = (at(cx, "view").left(), at(cx, "panel").top());
            assert!(
                now.0 <= previous.0 && now.1 <= previous.1,
                "travel never reverses"
            );
            assert_eq!(
                at(cx, "sibling-above"),
                above,
                "a transition moved its neighbour"
            );
            assert_eq!(
                at(cx, "sibling-below"),
                below,
                "a transition moved its neighbour"
            );
            samples.push(now);
            previous = now;
        }
        assert!(
            start.0 >= px(super::VIEW_TRAVEL - 1.),
            "the view starts offset: {start:?}"
        );
        assert!(
            samples[4].0 > px(0.) && samples[4].0 < start.0,
            "mid-flight at 100ms: {samples:?}"
        );
        assert_eq!(samples[16].0, px(0.), "the view settles by 340ms");
        assert_eq!(samples[19].1, at(cx, "sibling-above").bottom() + px(20.));
        assert_eq!(at(cx, "floating").origin, gpui::point(px(200.), px(10.)));
        step(cx, 500);
        let settled = frames.get();
        assert_eq!(step(cx, 500), 0, "a settled transition requests no frames");
        assert_eq!(frames.get(), settled);
    }

    #[gpui::test]
    fn choreography_staggers_rows_by_twenty_milliseconds_up_to_eight(
        cx: &mut gpui::TestAppContext,
    ) {
        let (_, cx) = stage(cx, true);
        cx.run_until_parked();
        let lift = |cx: &mut gpui::VisualTestContext, index: usize| {
            let slot = at(cx, "sibling-above").bottom() + px(40. + 20. * index as f32);
            at(cx, row(index)).top() - slot
        };
        step(cx, 60);
        assert!(lift(cx, 0) < lift(cx, 4), "the first row leads");
        assert_eq!(lift(cx, 4), px(super::TRAVEL), "row 4 waits 80ms");
        step(cx, 400);
        for index in 0..10 {
            assert_eq!(lift(cx, index), px(0.), "row {index} settles");
        }
    }

    #[gpui::test]
    fn choreography_reduced_motion_renders_the_settled_state_first(cx: &mut gpui::TestAppContext) {
        let (frames, cx) = stage(cx, false);
        cx.run_until_parked();
        let first = frames.get();
        assert_eq!(cx.debug_bounds("view").unwrap().left(), px(0.));
        assert_eq!(
            at(cx, "row-9").top(),
            at(cx, "sibling-above").bottom() + px(220.)
        );
        assert_eq!(step(cx, 500), 0, "reduced motion requests no frames");
        assert_eq!(frames.get(), first);
    }

    struct Feedback {
        key: &'static str,
        motion: bool,
        animating: Rc<Cell<usize>>,
    }

    impl Render for Feedback {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let palette = crate::presentation::shell_palette("dark", true);
            crate::gpui_view::begin_frame(palette, self.motion);
            super::begin_frame();
            let animating = self.animating.clone();
            div()
                .size(px(200.))
                .child(super::feedback(
                    div().size(px(40.)),
                    self.key,
                    super::Settle::Failure,
                    palette,
                    4.,
                ))
                .child(super::enter_nth(div().size(px(20.)), "entry", 3))
                .child(gpui::canvas(
                    |_, _, _| (),
                    move |_, (), _, _| animating.set(super::running()),
                ))
        }
    }

    fn redraw(
        window: &gpui::WindowHandle<Feedback>,
        cx: &mut gpui::TestAppContext,
        change: impl FnOnce(&mut Feedback),
    ) {
        window
            .update(cx, |view, _, cx| {
                change(view);
                cx.notify();
            })
            .unwrap();
        cx.run_until_parked();
    }

    #[gpui::test]
    fn expressive_feedback_plays_once_per_change_and_then_rests(cx: &mut gpui::TestAppContext) {
        let animating = Rc::new(Cell::new(0));
        let window = cx.open_window(size(px(240.), px(240.)), |_, _| Feedback {
            key: "failed-first",
            motion: true,
            animating: animating.clone(),
        });
        cx.run_until_parked();
        assert!(
            animating.get() > 0,
            "a new failure shakes and the entry rises"
        );
        cx.executor().advance_clock(Duration::from_millis(1000));
        redraw(&window, cx, |_| {});
        assert_eq!(animating.get(), 0, "the same failure never replays");
        redraw(&window, cx, |view| view.key = "failed-again");
        assert!(animating.get() > 0, "a changed failure shakes again");
    }

    #[gpui::test]
    fn expressive_feedback_holds_still_without_motion(cx: &mut gpui::TestAppContext) {
        let animating = Rc::new(Cell::new(usize::MAX));
        cx.open_window(size(px(240.), px(240.)), |_, _| Feedback {
            key: "failed",
            motion: false,
            animating: animating.clone(),
        });
        cx.run_until_parked();
        assert_eq!(
            animating.get(),
            0,
            "no failure, entry or shimmer asks for motion"
        );
    }

    #[test]
    fn board_entries_stagger_thirty_milliseconds_for_eight_steps_then_together() {
        assert_eq!(super::stagger(0), Duration::ZERO);
        assert_eq!(super::stagger(3), Duration::from_millis(90));
        assert_eq!(super::stagger(8), Duration::from_millis(240));
        assert_eq!(super::stagger(20), super::stagger(8));
    }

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
