use std::{
    hash::{DefaultHasher, Hash, Hasher},
    rc::Rc,
    sync::Arc,
};

use gpui::{
    App, Bounds, CursorStyle, DispatchPhase, Hitbox, HitboxBehavior, IntoElement, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Point, RenderImage, Role, TextAlign,
    TextRun, Window, canvas, div, point, prelude::*, px, rgb, size,
};

use super::{
    Store,
    assembly::Inspection,
    raster::{Camera, Frame, Palette, render},
    scene::Built,
};

pub(crate) struct Surface {
    signature: u64,
    image: Arc<RenderImage>,
    pub frame: Frame,
    pub camera: Camera,
    origin: Point<Pixels>,
    scale: f32,
}

#[derive(Clone, Copy)]
pub(crate) struct Drag {
    last: Point<Pixels>,
    travel: f32,
    pan: bool,
}

fn channels(color: u32) -> [u8; 3] {
    [(color >> 16) as u8, (color >> 8) as u8, color as u8]
}

fn aspect(store: &Store, key: &str) -> f32 {
    store.0.borrow().surfaces.get(key).map_or(1.6, |surface| {
        surface.frame.width as f32 / surface.frame.height.max(1) as f32
    })
}

pub(crate) fn inspect(
    store: &Store,
    key: &str,
    built: &Built,
    change: impl FnOnce(&mut Inspection, Camera, f32),
) {
    let aspect = aspect(store, key);
    let home = built.assembly.home(aspect);
    let mut blocks = store.0.borrow_mut();
    if let Some(live) = blocks.live.get_mut(key) {
        change(&mut live.inspection, home, aspect);
    }
}

fn signature(
    inspection: &Inspection,
    width: usize,
    height: usize,
    built: &Rc<Built>,
    palette: &Palette,
) -> u64 {
    let mut hasher = DefaultHasher::new();
    format!("{inspection:?}").hash(&mut hasher);
    (
        width,
        height,
        Rc::as_ptr(built) as usize,
        palette.background,
        palette.accent,
    )
        .hash(&mut hasher);
    hasher.finish()
}

fn tag(
    text: &str,
    at: Point<Pixels>,
    ink: u32,
    fill: u32,
    line: u32,
    window: &mut Window,
    cx: &mut App,
) {
    let style = window.text_style();
    let run = TextRun {
        len: text.len(),
        font: style.font(),
        color: rgb(ink).into(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let shaped = window
        .text_system()
        .shape_line(text.to_owned().into(), px(12.), &[run], None);
    let width = shaped.width + px(12.);
    let box_bounds = Bounds::new(point(at.x, at.y - px(10.)), size(width, px(20.)));
    window.paint_quad(
        gpui::fill(box_bounds, rgb(fill))
            .corner_radii(px(4.))
            .border_widths(px(1.))
            .border_color(rgb(line)),
    );
    shaped
        .paint(
            point(at.x + px(6.), at.y - px(8.)),
            px(16.),
            TextAlign::Left,
            None,
            window,
            cx,
        )
        .ok();
}

pub(crate) fn viewport(
    view: &super::block::BlockView,
    built: Rc<Built>,
    height: f32,
    window: &mut Window,
    cx: &mut App,
) -> impl IntoElement {
    let (store, key, title, palette) = (
        &view.store,
        view.key.as_str(),
        view.block.spec.title.as_str(),
        view.palette,
    );
    let focus = window
        .use_keyed_state(format!("scene-focus-{key}"), cx, |_, cx| {
            cx.focus_handle().tab_stop(true)
        })
        .read(cx)
        .clone();
    let raster = Palette {
        background: channels(palette.recess),
        accent: channels(palette.accent_graphic),
    };
    let keys = (store.clone(), key.to_owned(), built.clone());
    let wheel = (keys.clone(), focus.clone());
    let pinch = keys.clone();
    let paint = (store.clone(), key.to_owned(), built.clone(), focus.clone());
    div()
        .id(format!("scene-{key}"))
        .debug_selector({
            let key = key.to_owned();
            move || format!("scene-{key}")
        })
        .track_focus(&focus)
        .role(Role::Group)
        .aria_label(format!(
            "{title}: 3D view. Drag to rotate, Shift-drag to pan. Click the view or hold Command to zoom with scrolling; otherwise scrolling moves past it. Arrow keys rotate, plus and minus zoom, F fits the selected part, 0 resets the view, Escape clears the selection."
        ))
        .relative()
        .w_full()
        .h(px(height))
        .rounded(px(8.))
        .overflow_hidden()
        .bg(rgb(palette.recess))
        .border_1()
        .border_color(rgb(palette.divider))
        .focus(move |style| style.border_color(rgb(palette.focus)))
        .on_key_down(move |event, window, _| {
            let (store, key, built) = &keys;
            let shift = event.keystroke.modifiers.shift;
            let handled = match event.keystroke.key.as_str() {
                "left" | "right" | "up" | "down" => {
                    let (dx, dy) = match event.keystroke.key.as_str() {
                        "left" => (-12., 0.),
                        "right" => (12., 0.),
                        "up" => (0., 12.),
                        _ => (0., -12.),
                    };
                    inspect(store, key, built, |inspection, home, aspect| {
                        if shift {
                            inspection.pan(home, dx, -dy, 320. / aspect.max(0.1) * aspect.min(1.));
                        } else {
                            inspection.orbit(home, dx, dy);
                        }
                    });
                    true
                }
                "+" | "=" => {
                    inspect(store, key, built, |inspection, home, _| inspection.zoom(home, 1.15));
                    true
                }
                "-" => {
                    inspect(store, key, built, |inspection, home, _| inspection.zoom(home, 1. / 1.15));
                    true
                }
                "f" => {
                    inspect(store, key, built, |inspection, _, aspect| {
                        inspection.fit(&built.assembly, aspect)
                    });
                    true
                }
                "0" => {
                    inspect(store, key, built, |inspection, _, _| inspection.camera = None);
                    true
                }
                "escape" => {
                    let mut chosen = false;
                    inspect(store, key, built, |inspection, _, _| {
                        chosen = inspection.selected.is_some();
                        inspection.select(None);
                    });
                    chosen
                }
                _ => false,
            };
            if handled {
                window.refresh();
            }
        })
        .on_scroll(move |event, window, cx| {
            let ((store, key, built), focus) = &wheel;
            let delta = f32::from(event.delta.pixel_delta(px(16.)).y);
            let deliberate = focus.is_focused(window) || event.modifiers.platform || event.modifiers.control;
            if delta != 0. && deliberate {
                inspect(store, key, built, |inspection, home, _| {
                    inspection.zoom(home, (1. + delta * 0.0025).clamp(0.5, 1.5))
                });
                cx.stop_propagation();
                window.refresh();
            }
        })
        .on_pinch(move |event, window, _| {
            let (store, key, built) = &pinch;
            inspect(store, key, built, |inspection, home, _| {
                inspection.zoom(home, (1. + event.delta).clamp(0.5, 1.5))
            });
            window.refresh();
        })
        .child(
            canvas(
                |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
                move |bounds, hitbox: Hitbox, window, cx| {
                    let (store, key, built, focus) = paint;
                    let scale = window.scale_factor();
                    let width = (f32::from(bounds.size.width) * scale) as usize;
                    let height = (f32::from(bounds.size.height) * scale) as usize;
                    if width < 8 || height < 8 {
                        return;
                    }
                    let Some(inspection) = store.0.borrow().live.get(&key).map(|live| live.inspection.clone()) else {
                        return;
                    };
                    let wanted = signature(&inspection, width, height, &built, &raster);
                    let stale = store
                        .0
                        .borrow()
                        .surfaces
                        .get(&key)
                        .is_none_or(|surface| surface.signature != wanted);
                    if stale {
                        let camera = built
                            .assembly
                            .camera(&inspection, width as f32 / height as f32);
                        let frame = render(&built.assembly.placed(&inspection), &camera, width, height, raster);
                        let Ok(image) = gpui::Image::from_bytes(gpui::ImageFormat::Pnm, frame.netpbm())
                            .to_image_data(cx.svg_renderer())
                        else {
                            return;
                        };
                        let previous = store.0.borrow_mut().surfaces.insert(
                            key.clone(),
                            Surface {
                                signature: wanted,
                                image,
                                frame,
                                camera,
                                origin: bounds.origin,
                                scale,
                            },
                        );
                        if let Some(previous) = previous {
                            window.drop_image(previous.image).ok();
                        }
                    }
                    let (image, camera, frame_size) = {
                        let mut blocks = store.0.borrow_mut();
                        let Some(surface) = blocks.surfaces.get_mut(&key) else {
                            return;
                        };
                        surface.origin = bounds.origin;
                        surface.scale = scale;
                        (
                            surface.image.clone(),
                            surface.camera,
                            (surface.frame.width, surface.frame.height),
                        )
                    };
                    window
                        .paint_image(bounds, bounds, px(8.).into(), image, 0, false)
                        .ok();
                    let callouts = built.assembly.parts.iter().enumerate().filter_map(|(index, part)| {
                        let selected = inspection.selected.as_deref() == Some(part.id.as_str());
                        let text = match built.labels.get(&part.id) {
                            Some(label) if selected => format!("{} · {label}", part.name),
                            Some(label) => label.clone(),
                            None if selected => part.name.clone(),
                            None => return None,
                        };
                        let anchor = built.assembly.anchor(index, inspection.explode)?;
                        let [x, y, _] = camera.project(anchor, frame_size.0, frame_size.1)?;
                        Some((text, point(bounds.origin.x + px(x / scale), bounds.origin.y + px(y / scale)), selected))
                    });
                    for (text, at, selected) in callouts.collect::<Vec<_>>() {
                        let end = point(
                            (at.x + px(36.)).min(bounds.origin.x + bounds.size.width - px(140.)),
                            (at.y - px(24.)).max(bounds.origin.y + px(14.)),
                        );
                        let mut leader = gpui::PathBuilder::stroke(px(1.));
                        leader.move_to(at);
                        leader.line_to(end);
                        if let Ok(path) = leader.build() {
                            window.paint_path(path, rgb(if selected { palette.accent_graphic } else { palette.secondary_ink }));
                        }
                        window.paint_quad(gpui::fill(
                            Bounds::new(at - point(px(3.), px(3.)), size(px(6.), px(6.))),
                            rgb(palette.accent_graphic),
                        ).corner_radii(px(3.)));
                        tag(&text, end, palette.ink, palette.sheet, if selected { palette.accent_graphic } else { palette.divider }, window, cx);
                    }
                    window.set_cursor_style(CursorStyle::OpenHand, &hitbox);
                    let down = (store.clone(), key.clone(), hitbox.clone(), focus);
                    window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
                        let (store, key, hitbox, focus) = &down;
                        if phase != DispatchPhase::Bubble || !hitbox.is_hovered(window) {
                            return;
                        }
                        store.0.borrow_mut().drags.insert(
                            key.clone(),
                            Drag {
                                last: event.position,
                                travel: 0.,
                                pan: event.button != MouseButton::Left || event.modifiers.shift,
                            },
                        );
                        window.capture_pointer(hitbox.id);
                        window.focus(focus, cx);
                    });
                    let moving = (store.clone(), key.clone(), built.clone());
                    window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, _| {
                        let (store, key, built) = &moving;
                        if phase != DispatchPhase::Bubble {
                            return;
                        }
                        let Some(drag) = store.0.borrow().drags.get(key).copied() else {
                            return;
                        };
                        let delta = event.position - drag.last;
                        let (dx, dy) = (f32::from(delta.x), f32::from(delta.y));
                        let travel = drag.travel + dx.abs() + dy.abs();
                        store.0.borrow_mut().drags.insert(
                            key.clone(),
                            Drag {
                                last: event.position,
                                travel,
                                pan: drag.pan,
                            },
                        );
                        if travel <= 3. {
                            return;
                        }
                        let rows = store.0.borrow().surfaces.get(key).map_or(320., |surface| {
                            surface.frame.height as f32 / surface.scale
                        });
                        inspect(store, key, built, |inspection, home, _| {
                            if drag.pan {
                                inspection.pan(home, dx, dy, rows);
                            } else {
                                inspection.orbit(home, dx, -dy);
                            }
                        });
                        window.refresh();
                    });
                    let up = (store, key, built);
                    window.on_mouse_event(move |event: &MouseUpEvent, phase, window, _| {
                        let (store, key, built) = &up;
                        if phase != DispatchPhase::Bubble {
                            return;
                        }
                        let Some(drag) = store.0.borrow_mut().drags.remove(key) else {
                            return;
                        };
                        window.release_pointer();
                        if drag.travel > 3. {
                            return;
                        }
                        let picked = store.0.borrow().surfaces.get(key).and_then(|surface| {
                            let local = event.position - surface.origin;
                            surface.frame.part_at(
                                f32::from(local.x) * surface.scale,
                                f32::from(local.y) * surface.scale,
                            )
                        });
                        let id = picked
                            .and_then(|index| built.assembly.parts.get(usize::from(index)))
                            .map(|part| part.id.clone());
                        inspect(store, key, built, |inspection, _, _| inspection.select(id));
                        window.refresh();
                    });
                },
            )
            .size_full(),
        )
}
