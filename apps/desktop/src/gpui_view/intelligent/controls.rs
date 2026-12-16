use std::{cell::Cell, rc::Rc};

use gpui::{
    App, Bounds, DispatchPhase, Hitbox, HitboxBehavior, IntoElement, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, Pixels, Role, Window, canvas, div, point, prelude::*, px, rgb,
    size,
};

use crate::{gpui_view::SceneProbe, presentation::ShellPalette};

pub(crate) type SetFraction = Rc<dyn Fn(f32, &mut Window, &mut App)>;
pub(crate) type Nudge = Rc<dyn Fn(Step, &mut Window, &mut App)>;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Step {
    Down,
    Up,
    PageDown,
    PageUp,
    Start,
    End,
}

pub(crate) struct Track {
    pub id: String,
    pub label: String,
    pub value_text: String,
    pub value: f64,
    pub range: (f64, f64, f64),
    pub fraction: f32,
    pub stops: Vec<f32>,
    pub disabled: bool,
    pub set: SetFraction,
    pub nudge: Nudge,
}

fn fraction_at(bounds: Bounds<Pixels>, x: Pixels) -> f32 {
    let inner = f32::from(bounds.size.width) - 16.;
    ((f32::from(x - bounds.origin.x) - 8.) / inner.max(1.)).clamp(0., 1.)
}

pub(crate) fn step_of(key: &str, shift: bool) -> Option<Step> {
    Some(match key {
        "left" | "down" if shift => Step::PageDown,
        "right" | "up" if shift => Step::PageUp,
        "left" | "down" => Step::Down,
        "right" | "up" => Step::Up,
        "pagedown" => Step::PageDown,
        "pageup" => Step::PageUp,
        "home" => Step::Start,
        "end" => Step::End,
        _ => return None,
    })
}

pub(crate) fn track(
    track: Track,
    palette: ShellPalette,
    window: &mut Window,
    cx: &mut App,
) -> impl IntoElement {
    let focus = window
        .use_keyed_state(format!("track-focus-{}", track.id), cx, |_, cx| {
            cx.focus_handle().tab_stop(true)
        })
        .read(cx)
        .clone();
    let dragging = window
        .use_keyed_state(format!("track-drag-{}", track.id), cx, |_, _| {
            Rc::new(Cell::new(false))
        })
        .read(cx)
        .clone();
    let nudge = track.nudge.clone();
    let disabled = track.disabled;
    let set = track.set.clone();
    let fraction = track.fraction.clamp(0., 1.);
    let stops = track.stops.clone();
    let id = track.id.clone();
    div()
        .scene_probe(&track.id)
        .id(track.id.clone())
        .debug_selector(move || id.clone())
        .track_focus(&focus)
        .role(Role::Slider)
        .aria_label(track.label)
        .aria_value(track.value_text)
        .aria_numeric_value(track.value)
        .aria_min_numeric_value(track.range.0)
        .aria_max_numeric_value(track.range.1)
        .aria_numeric_value_step(track.range.2)
        .h(px(28.))
        .w_full()
        .min_w(px(96.))
        .rounded(px(6.))
        .border_1()
        .border_color(gpui::transparent_black())
        .focus(move |style| style.border_color(rgb(palette.focus)))
        .on_key_down(move |event, window, cx| {
            if disabled {
                return;
            }
            if let Some(step) = step_of(
                event.keystroke.key.as_str(),
                event.keystroke.modifiers.shift,
            ) {
                nudge(step, window, cx);
                cx.stop_propagation();
                window.refresh();
            }
        })
        .child(
            canvas(
                |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
                move |bounds, hitbox: Hitbox, window, _| {
                    let middle = bounds.origin.y + bounds.size.height / 2.;
                    let left = bounds.origin.x + px(8.);
                    let width = bounds.size.width - px(16.);
                    let line = |from: f32, to: f32, color: u32, window: &mut Window| {
                        window.paint_quad(
                            gpui::fill(
                                Bounds::new(
                                    point(left + width * from, middle - px(2.)),
                                    size(width * (to - from), px(4.)),
                                ),
                                rgb(color),
                            )
                            .corner_radii(px(2.)),
                        );
                    };
                    line(0., 1., palette.divider, window);
                    if !disabled {
                        line(0., fraction, palette.accent_graphic, window);
                    }
                    for stop in &stops {
                        window.paint_quad(gpui::fill(
                            Bounds::new(
                                point(left + width * *stop - px(1.), middle - px(6.)),
                                size(px(2.), px(12.)),
                            ),
                            rgb(palette.secondary_ink),
                        ));
                    }
                    let thumb = point(left + width * fraction, middle);
                    window.paint_quad(
                        gpui::fill(
                            Bounds::new(thumb - point(px(8.), px(8.)), size(px(16.), px(16.))),
                            rgb(if disabled {
                                palette.divider
                            } else {
                                palette.sheet
                            }),
                        )
                        .corner_radii(px(8.))
                        .border_widths(px(2.))
                        .border_color(rgb(if disabled {
                            palette.divider
                        } else {
                            palette.accent_graphic
                        })),
                    );
                    if disabled {
                        return;
                    }
                    window.set_cursor_style(gpui::CursorStyle::PointingHand, &hitbox);
                    let down = (set.clone(), hitbox.clone(), dragging.clone());
                    window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
                        let (set, hitbox, dragging) = &down;
                        if phase != DispatchPhase::Bubble
                            || event.button != MouseButton::Left
                            || !hitbox.is_hovered(window)
                        {
                            return;
                        }
                        dragging.set(true);
                        window.capture_pointer(hitbox.id);
                        set(fraction_at(bounds, event.position.x), window, cx);
                        window.refresh();
                    });
                    let moving = (set.clone(), dragging.clone());
                    window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                        let (set, dragging) = &moving;
                        if phase != DispatchPhase::Bubble
                            || !dragging.get()
                            || event.pressed_button != Some(MouseButton::Left)
                        {
                            return;
                        }
                        set(fraction_at(bounds, event.position.x), window, cx);
                        window.refresh();
                    });
                    window.on_mouse_event(move |_: &MouseUpEvent, phase, window, _| {
                        if phase == DispatchPhase::Bubble && dragging.replace(false) {
                            window.release_pointer();
                        }
                    });
                },
            )
            .size_full(),
        )
}
