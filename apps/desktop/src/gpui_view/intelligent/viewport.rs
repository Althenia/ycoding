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

use crate::gpui_view::SceneProbe;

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
    bounds: Bounds<Pixels>,
}

#[derive(Clone, Copy)]
pub(crate) struct Drag {
    button: MouseButton,
    last: Point<Pixels>,
    moved: bool,
    pan: bool,
}

impl Drag {
    fn advance(&mut self, position: Point<Pixels>, store: &Store, key: &str, built: &Built) {
        let delta = position - self.last;
        let (dx, dy) = (f32::from(delta.x), f32::from(delta.y));
        if (dx == 0. && dy == 0.) || (!self.moved && dx.hypot(dy) <= 5.) {
            return;
        }
        self.last = position;
        self.moved = true;
        let rows = store
            .0
            .borrow()
            .surfaces
            .get(key)
            .map_or(320., |surface| f32::from(surface.bounds.size.height));
        inspect(store, key, built, |inspection, home, _| {
            if self.pan {
                inspection.pan(home, dx, dy, rows);
            } else {
                inspection.orbit(home, dx, -dy);
            }
        });
    }
}

fn luminance(color: u32) -> f32 {
    let [red, green, blue] = channels(color).map(f32::from);
    (0.2126 * red + 0.7152 * green + 0.0722 * blue) / 255.
}

pub(crate) fn stage(
    palette: crate::presentation::ShellPalette,
) -> crate::presentation::ShellPalette {
    if luminance(palette.recess) > 0.5 {
        crate::presentation::shell_palette("dark", true)
    } else {
        palette
    }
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

pub(crate) fn dial_size(block_width: f32, window_width: f32, window_height: f32) -> f32 {
    if block_width <= super::layout::WRAP_AT {
        39.
    } else if block_width <= super::layout::SPLIT_ABOVE {
        49.
    } else if (726. ..=875.).contains(&window_height) && window_width >= 850. {
        54.
    } else {
        63.
    }
}

pub(crate) fn dial(
    store: Store,
    key: String,
    built: Rc<Built>,
    part: String,
    palette: crate::presentation::ShellPalette,
    size: f32,
) -> impl IntoElement {
    let palette = stage(palette);
    let raster = Palette {
        background: channels(palette.recess),
        accent: channels(palette.accent_graphic),
    };
    let surface = format!("{key}\u{1f}dial");
    div()
        .size(px(size))
        .flex_none()
        .rounded(px(size / 2.))
        .overflow_hidden()
        .bg(rgb(palette.recess))
        .border_1()
        .border_color(rgb(palette.divider))
        .child(
            canvas(
                |_, _, _| (),
                move |bounds, (), window, cx| {
                    let side = (f32::from(bounds.size.width) * window.scale_factor()) as usize;
                    let Some((placed, camera)) = built.assembly.dial(&part) else {
                        return;
                    };
                    if side < 8 {
                        return;
                    }
                    let mut hasher = DefaultHasher::new();
                    (
                        side,
                        Rc::as_ptr(&built) as usize,
                        &part,
                        raster.background,
                        raster.accent,
                    )
                        .hash(&mut hasher);
                    let wanted = hasher.finish();
                    let stale = store
                        .0
                        .borrow()
                        .surfaces
                        .get(&surface)
                        .is_none_or(|surface| surface.signature != wanted);
                    if stale {
                        let frame = render(&placed, &camera, side, side, raster);
                        let Ok(image) =
                            gpui::Image::from_bytes(gpui::ImageFormat::Pnm, frame.netpbm())
                                .to_image_data(cx.svg_renderer())
                        else {
                            return;
                        };
                        let previous = store.0.borrow_mut().surfaces.insert(
                            surface.clone(),
                            Surface {
                                signature: wanted,
                                image,
                                frame,
                                camera,
                                bounds,
                            },
                        );
                        if let Some(previous) = previous {
                            window.drop_image(previous.image).ok();
                        }
                    }
                    let Some(image) = store
                        .0
                        .borrow()
                        .surfaces
                        .get(&surface)
                        .map(|surface| surface.image.clone())
                    else {
                        return;
                    };
                    window
                        .paint_image(bounds, bounds, px(27.).into(), image, 0, false)
                        .ok();
                },
            )
            .size_full(),
        )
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

const CALLOUT_HEIGHT: f32 = 20.;
const CALLOUT_PAD: f32 = 10.;
const CALLOUT_GAP: f32 = 6.;
const CALLOUT_OFFSET_X: f32 = 34.;
const CALLOUT_ELBOW_X: f32 = 10.;

#[derive(Clone, Debug, PartialEq)]
struct CalloutInput {
    anchor: [f32; 2],
    width: f32,
    selected: bool,
}

#[derive(Clone, Debug, PartialEq)]
struct PlacedCallout {
    index: usize,
    anchor: [f32; 2],
    knee: [f32; 2],
    edge: [f32; 2],
    box_origin: [f32; 2],
    box_size: [f32; 2],
    selected: bool,
}

fn relax_vertical(items: &mut [(usize, f32, f32, bool)], height: f32, pad_y: f32) {
    if items.is_empty() {
        return;
    }
    let usable = (height - 2. * pad_y).max(CALLOUT_HEIGHT);
    let total_h = items.len() as f32 * CALLOUT_HEIGHT;
    let max_gap = if items.len() > 1 {
        ((usable - total_h) / (items.len() - 1) as f32).clamp(0., CALLOUT_GAP)
    } else {
        0.
    };
    let step = CALLOUT_HEIGHT + max_gap;
    let min_y = pad_y;
    let max_y = (height - pad_y - CALLOUT_HEIGHT).max(min_y);

    items.sort_by(|a, b| {
        a.1.total_cmp(&b.1)
            .then_with(|| b.3.cmp(&a.3))
            .then_with(|| a.0.cmp(&b.0))
    });

    items[0].2 = (items[0].1 - CALLOUT_HEIGHT * 0.5).clamp(min_y, max_y);
    for i in 1..items.len() {
        let desired = (items[i].1 - CALLOUT_HEIGHT * 0.5).clamp(min_y, max_y);
        items[i].2 = desired.max(items[i - 1].2 + step);
    }
    if let Some(last) = items.last_mut()
        && last.2 > max_y
    {
        last.2 = max_y;
        for i in (0..items.len() - 1).rev() {
            items[i].2 = items[i].2.min(items[i + 1].2 - step).max(min_y);
        }
    }
}

fn layout_callouts(inputs: &[CalloutInput], viewport: [f32; 2]) -> Vec<PlacedCallout> {
    if inputs.is_empty() {
        return Vec::new();
    }
    let vw = viewport[0].max(1.);
    let vh = viewport[1].max(1.);
    let pad_x = CALLOUT_PAD.min(vw * 0.05);
    let pad_y = CALLOUT_PAD.min(vh * 0.05);
    let max_box_w = (vw - 2. * pad_x).max(1.);
    let mid_x = vw * 0.5;

    let widths: Vec<f32> = inputs
        .iter()
        .map(|item| item.width.clamp(1., max_box_w))
        .collect();

    let mut left_indices = Vec::new();
    let mut right_indices = Vec::new();
    for (index, input) in inputs.iter().enumerate() {
        if input.anchor[0] < mid_x {
            left_indices.push(index);
        } else {
            right_indices.push(index);
        }
    }

    let max_left_w = left_indices
        .iter()
        .map(|&i| widths[i])
        .fold(0_f32, f32::max);
    let min_left_anchor = left_indices
        .iter()
        .map(|&i| inputs[i].anchor[0])
        .fold(f32::INFINITY, f32::min);
    let left_rail_right = if left_indices.is_empty() {
        pad_x
    } else {
        (min_left_anchor - CALLOUT_OFFSET_X).clamp(pad_x + max_left_w, (vw - pad_x).max(pad_x))
    };

    let max_right_w = right_indices
        .iter()
        .map(|&i| widths[i])
        .fold(0_f32, f32::max);
    let max_right_anchor = right_indices
        .iter()
        .map(|&i| inputs[i].anchor[0])
        .fold(f32::NEG_INFINITY, f32::max);
    let right_rail_left = if right_indices.is_empty() {
        vw - pad_x
    } else {
        (max_right_anchor + CALLOUT_OFFSET_X).clamp(pad_x, (vw - pad_x - max_right_w).max(pad_x))
    };

    let mut y_pos = vec![0_f32; inputs.len()];

    let mut left_items: Vec<(usize, f32, f32, bool)> = left_indices
        .iter()
        .map(|&i| (i, inputs[i].anchor[1], 0., inputs[i].selected))
        .collect();
    relax_vertical(&mut left_items, vh, pad_y);
    for (i, _, y, _) in left_items {
        y_pos[i] = y;
    }

    let mut right_items: Vec<(usize, f32, f32, bool)> = right_indices
        .iter()
        .map(|&i| (i, inputs[i].anchor[1], 0., inputs[i].selected))
        .collect();
    relax_vertical(&mut right_items, vh, pad_y);
    for (i, _, y, _) in right_items {
        y_pos[i] = y;
    }

    let mut placed: Vec<PlacedCallout> = (0..inputs.len())
        .map(|i| {
            let input = &inputs[i];
            let w = widths[i];
            let is_left = input.anchor[0] < mid_x;
            let (box_x, edge_x, knee_x) = if is_left {
                let x = (left_rail_right - w).clamp(pad_x, (vw - pad_x - w).max(pad_x));
                let edge = x + w;
                let knee = (edge + CALLOUT_ELBOW_X).min(input.anchor[0]).max(edge);
                (x, edge, knee)
            } else {
                let x = right_rail_left.clamp(pad_x, (vw - pad_x - w).max(pad_x));
                let edge = x;
                let knee = (edge - CALLOUT_ELBOW_X).max(input.anchor[0]).min(edge);
                (x, edge, knee)
            };
            let y = y_pos[i];
            PlacedCallout {
                index: i,
                anchor: input.anchor,
                knee: [knee_x, input.anchor[1]],
                edge: [edge_x, y + CALLOUT_HEIGHT * 0.5],
                box_origin: [box_x, y],
                box_size: [w, CALLOUT_HEIGHT],
                selected: input.selected,
            }
        })
        .collect();

    let has_cross_overlap = (0..placed.len()).any(|i| {
        (i + 1..placed.len()).any(|j| {
            let a = &placed[i];
            let b = &placed[j];
            let x_overlap = a.box_origin[0] < b.box_origin[0] + b.box_size[0] + CALLOUT_GAP
                && b.box_origin[0] < a.box_origin[0] + a.box_size[0] + CALLOUT_GAP;
            let y_overlap = a.box_origin[1] < b.box_origin[1] + b.box_size[1] + 0.5
                && b.box_origin[1] < a.box_origin[1] + a.box_size[1] + 0.5;
            x_overlap && y_overlap
        })
    });

    if has_cross_overlap {
        let mut all_items: Vec<(usize, f32, f32, bool)> = (0..inputs.len())
            .map(|i| (i, inputs[i].anchor[1], 0., inputs[i].selected))
            .collect();
        relax_vertical(&mut all_items, vh, pad_y);
        for (i, _, y, _) in all_items {
            placed[i].box_origin[1] = y;
            placed[i].edge[1] = y + CALLOUT_HEIGHT * 0.5;
        }
    }

    placed
}

fn shape_tag(text: &str, ink: u32, window: &mut Window) -> (gpui::ShapedLine, f32) {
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
    let width = f32::from(shaped.width) + 12.;
    (shaped, width)
}

fn paint_tag(
    shaped: &gpui::ShapedLine,
    box_origin: Point<Pixels>,
    box_size: gpui::Size<Pixels>,
    fill: u32,
    line: u32,
    window: &mut Window,
    cx: &mut App,
) {
    let box_bounds = Bounds::new(box_origin, box_size);
    window.paint_quad(
        gpui::fill(box_bounds, rgb(fill))
            .corner_radii(px(4.))
            .border_widths(px(1.))
            .border_color(rgb(line)),
    );
    shaped
        .paint(
            point(box_origin.x + px(6.), box_origin.y + px(2.)),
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
    focus: gpui::FocusHandle,
) -> impl IntoElement + gpui::Styled {
    let (store, key, title, palette) = (
        &view.store,
        view.key.as_str(),
        view.block.spec.title.as_str(),
        stage(view.palette),
    );
    let raster = Palette {
        background: channels(palette.recess),
        accent: channels(palette.accent_graphic),
    };
    let escape = if store.expanded(key) {
        "Escape returns to the answer."
    } else {
        "Escape clears the selection."
    };
    let keys = (store.clone(), key.to_owned(), built.clone());
    let wheel = (keys.clone(), focus.clone());
    let pinch = keys.clone();
    let paint = (store.clone(), key.to_owned(), built.clone(), focus.clone());
    div()
        .id(format!("scene-{key}"))
        .scene_probe(&format!("scene-{key}"))
        .debug_selector({
            let key = key.to_owned();
            move || format!("scene-{key}")
        })
        .track_focus(&focus)
        .role(Role::Group)
        .aria_label(format!(
            "{title}: 3D view. Drag to rotate, Shift-drag to pan. Click the view or hold Command to zoom with scrolling; otherwise scrolling moves past it. Arrow keys rotate, plus and minus zoom, right and left brackets select the next or previous part, F fits the selected part, 0 resets the view. {escape}"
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
        .on_key_down(move |event, window, cx| {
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
                            inspection.nudge(
                                home,
                                dx,
                                dy,
                                super::motion::now_ms(),
                                crate::gpui_view::frame_motion(),
                            );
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
                        inspection.fit(
                            &built.assembly,
                            aspect,
                            super::motion::now_ms(),
                            crate::gpui_view::frame_motion(),
                        )
                    });
                    true
                }
                "0" => {
                    inspect(store, key, built, |inspection, home, _| {
                        inspection.reset_view(
                            home,
                            super::motion::now_ms(),
                            crate::gpui_view::frame_motion(),
                        )
                    });
                    true
                }
                "]" | "[" => {
                    let forward = event.keystroke.key == "]";
                    inspect(store, key, built, |inspection, _, _| {
                        inspection.step(&built.assembly, forward)
                    });
                    true
                }
                "e" | "E" => {
                    inspect(store, key, built, |inspection, _, _| {
                        let target = if inspection.explode < 0.5 { 1. } else { 0. };
                        inspection.glide_explode(
                            target,
                            super::motion::now_ms(),
                            super::motion::ASSEMBLE_MS,
                            crate::gpui_view::frame_motion(),
                        );
                    });
                    true
                }
                digit
                    if digit.len() == 1
                        && digit.as_bytes()[0].is_ascii_digit()
                        && digit != "0" =>
                {
                    let index = (digit.as_bytes()[0] - b'1') as usize;
                    if let Some(part) = built.assembly.parts.get(index) {
                        let id = part.id.clone();
                        inspect(store, key, built, |inspection, _, _| {
                            inspection.select(Some(id))
                        });
                        true
                    } else {
                        false
                    }
                }
                "escape" if !store.expanded(key) => {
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
                cx.stop_propagation();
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
                    let running = store
                        .0
                        .borrow_mut()
                        .live
                        .get_mut(&key)
                        .is_some_and(|live| live.inspection.advance(super::motion::now_ms()));
                    if running {
                        window.request_animation_frame();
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
                                bounds,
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
                        surface.bounds = bounds;
                        (
                            surface.image.clone(),
                            surface.camera,
                            (surface.frame.width, surface.frame.height),
                        )
                    };
                    window
                        .paint_image(bounds, bounds, px(8.).into(), image, 0, false)
                        .ok();
                    let leaders = if inspection.explode > 0. {
                        built.assembly.first_of_each_group()
                    } else {
                        Vec::new()
                    };
                    let raw_callouts: Vec<(String, Point<Pixels>, bool)> = built
                        .assembly
                        .parts
                        .iter()
                        .enumerate()
                        .filter_map(|(index, part)| {
                            let selected = inspection.selected.as_deref() == Some(part.id.as_str());
                            let text = match built.labels.get(&part.id) {
                                Some(label) if selected => format!("{} · {label}", part.name),
                                Some(label) => label.clone(),
                                None if selected => part.name.clone(),
                                None if leaders.contains(&index) => {
                                    super::assembly::group_label(part.group.as_deref()?)
                                }
                                None => return None,
                            };
                            let anchor = built.assembly.anchor(index, inspection.explode)?;
                            let [x, y, _] = camera.project(anchor, frame_size.0, frame_size.1)?;
                            let at = point(
                                bounds.size.width * (x / frame_size.0 as f32),
                                bounds.size.height * (y / frame_size.1 as f32),
                            );
                            Some((text, at, selected))
                        })
                        .collect();
                    let shaped_callouts: Vec<(gpui::ShapedLine, CalloutInput)> = raw_callouts
                        .into_iter()
                        .map(|(text, at, selected)| {
                            let (shaped, width) = shape_tag(&text, palette.ink, window);
                            (
                                shaped,
                                CalloutInput {
                                    anchor: [f32::from(at.x), f32::from(at.y)],
                                    width,
                                    selected,
                                },
                            )
                        })
                        .collect();
                    let inputs: Vec<CalloutInput> = shaped_callouts
                        .iter()
                        .map(|(_, input)| input.clone())
                        .collect();
                    let mut placed = layout_callouts(
                        &inputs,
                        [f32::from(bounds.size.width), f32::from(bounds.size.height)],
                    );
                    placed.sort_by_key(|item| item.selected);
                    let to_world = |pt: [f32; 2]| point(bounds.origin.x + px(pt[0]), bounds.origin.y + px(pt[1]));
                    for item in &placed {
                        let at = to_world(item.anchor);
                        let knee = to_world(item.knee);
                        let edge = to_world(item.edge);
                        let mut leader = gpui::PathBuilder::stroke(px(1.));
                        leader.move_to(at);
                        leader.line_to(knee);
                        leader.line_to(edge);
                        if let Ok(path) = leader.build() {
                            window.paint_path(
                                path,
                                rgb(if item.selected {
                                    palette.accent_graphic
                                } else {
                                    palette.secondary_ink
                                }),
                            );
                        }
                    }
                    for item in &placed {
                        let at = to_world(item.anchor);
                        window.paint_quad(
                            gpui::fill(
                                Bounds::new(at - point(px(3.), px(3.)), size(px(6.), px(6.))),
                                rgb(palette.accent_graphic),
                            )
                            .corner_radii(px(3.)),
                        );
                    }
                    for item in &placed {
                        let (shaped, _) = &shaped_callouts[item.index];
                        paint_tag(
                            shaped,
                            to_world(item.box_origin),
                            size(px(item.box_size[0]), px(item.box_size[1])),
                            palette.sheet,
                            if item.selected {
                                palette.accent_graphic
                            } else {
                                palette.divider
                            },
                            window,
                            cx,
                        );
                    }
                    window.set_cursor_style(CursorStyle::OpenHand, &hitbox);
                    let down = (store.clone(), key.clone(), hitbox.clone(), focus);
                    window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
                        let (store, key, hitbox, focus) = &down;
                        if phase != DispatchPhase::Bubble || !hitbox.is_hovered_at(event.position, window) {
                            return;
                        }
                        if store.0.borrow().drags.contains_key(key) {
                            return;
                        }
                        store.0.borrow_mut().drags.insert(
                            key.clone(),
                            Drag {
                                button: event.button,
                                last: event.position,
                                moved: false,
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
                        let Some(mut drag) = store.0.borrow().drags.get(key).copied() else {
                            return;
                        };
                        if event.pressed_button != Some(drag.button) {
                            return;
                        }
                        if drag.last == event.position {
                            return;
                        }
                        drag.advance(event.position, store, key, built);
                        if drag.moved {
                            store.0.borrow_mut().drags.insert(key.clone(), drag);
                            window.refresh();
                        }
                    });
                    let up = (store, key, built);
                    window.on_mouse_event(move |event: &MouseUpEvent, phase, window, _| {
                        let (store, key, built) = &up;
                        if phase != DispatchPhase::Bubble {
                            return;
                        }
                        let Some(mut drag) = store.0.borrow().drags.get(key).copied() else {
                            return;
                        };
                        if drag.button != event.button {
                            return;
                        }
                        store.0.borrow_mut().drags.remove(key);
                        window.release_pointer();
                        drag.advance(event.position, store, key, built);
                        if drag.moved || drag.button != MouseButton::Left {
                            window.refresh();
                            return;
                        }
                        let picked = store.0.borrow().surfaces.get(key).and_then(|surface| {
                            let local = event.position - surface.bounds.origin;
                            let area = surface.bounds.size;
                            surface.frame.part_at(
                                f32::from(local.x) / f32::from(area.width) * surface.frame.width as f32,
                                f32::from(local.y) / f32::from(area.height) * surface.frame.height as f32,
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

#[cfg(test)]
mod tests {
    use crate::presentation::shell_palette;

    use super::{luminance, stage};

    #[test]
    fn the_stage_stays_dark_in_the_light_theme_and_follows_a_dark_theme() {
        let light = shell_palette("light", false);
        assert!(luminance(light.recess) > 0.5);
        assert!(luminance(stage(light).recess) < 0.2);
        let dark = shell_palette("dark", true);
        assert_eq!(stage(dark).recess, dark.recess);
    }

    #[test]
    fn the_dial_size_follows_the_reference_cascade() {
        assert_eq!(super::dial_size(900., 1440., 900.), 63.);
        assert_eq!(super::dial_size(811., 1440., 876.), 63.);
        assert_eq!(super::dial_size(811., 1440., 725.), 63.);
        assert_eq!(super::dial_size(811., 849., 800.), 63.);
        assert_eq!(super::dial_size(811., 850., 726.), 54.);
        assert_eq!(super::dial_size(811., 850., 875.), 54.);
        assert_eq!(super::dial_size(900., 1200., 800.), 54.);
        assert_eq!(super::dial_size(810., 1440., 900.), 49.);
        assert_eq!(super::dial_size(810., 1440., 800.), 49.);
        assert_eq!(super::dial_size(536., 1440., 800.), 49.);
        assert_eq!(super::dial_size(535., 1440., 900.), 39.);
        assert_eq!(super::dial_size(535., 1440., 800.), 39.);
        assert_eq!(super::dial_size(390., 390., 844.), 39.);
    }

    fn rects_overlap(a: &super::PlacedCallout, b: &super::PlacedCallout) -> bool {
        let ax2 = a.box_origin[0] + a.box_size[0];
        let ay2 = a.box_origin[1] + a.box_size[1];
        let bx2 = b.box_origin[0] + b.box_size[0];
        let by2 = b.box_origin[1] + b.box_size[1];
        a.box_origin[0] < bx2
            && b.box_origin[0] < ax2
            && a.box_origin[1] < by2
            && b.box_origin[1] < ay2
    }

    fn segment_hits_rect(p0: [f32; 2], p1: [f32; 2], rect: &super::PlacedCallout) -> bool {
        let (x0, y0) = (p0[0], p0[1]);
        let (x1, y1) = (p1[0], p1[1]);
        let rx0 = rect.box_origin[0];
        let ry0 = rect.box_origin[1];
        let rx1 = rx0 + rect.box_size[0];
        let ry1 = ry0 + rect.box_size[1];
        let dx = x1 - x0;
        let dy = y1 - y0;
        let mut t0 = 0_f32;
        let mut t1 = 1_f32;
        for (p, q) in [
            (-dx, x0 - rx0),
            (dx, rx1 - x0),
            (-dy, y0 - ry0),
            (dy, ry1 - y0),
        ] {
            if p.abs() < f32::EPSILON {
                if q < 0. {
                    return false;
                }
            } else {
                let r = q / p;
                if p < 0. {
                    if r > t1 {
                        return false;
                    }
                    t0 = t0.max(r);
                } else {
                    if r < t0 {
                        return false;
                    }
                    t1 = t1.min(r);
                }
            }
        }
        t0 <= t1
    }

    #[test]
    fn callouts_never_overlap_or_cross_other_labels_across_viewports() {
        let viewports = [
            [1680., 520.],
            [1000., 420.],
            [930., 340.],
            [625., 340.],
            [640., 300.],
            [390., 280.],
        ];
        for [vw, vh] in viewports {
            let sx = vw / 930.;
            let sy = vh / 340.;
            let inputs = vec![
                super::CalloutInput {
                    anchor: [260. * sx, 210. * sy],
                    width: 88.,
                    selected: false,
                },
                super::CalloutInput {
                    anchor: [390. * sx, 190. * sy],
                    width: 84.,
                    selected: false,
                },
                super::CalloutInput {
                    anchor: [460. * sx, 175. * sy],
                    width: 48.,
                    selected: true,
                },
                super::CalloutInput {
                    anchor: [560. * sx, 180. * sy],
                    width: 88.,
                    selected: false,
                },
                super::CalloutInput {
                    anchor: [590. * sx, 186. * sy],
                    width: 92.,
                    selected: false,
                },
            ];
            let placed = super::layout_callouts(&inputs, [vw, vh]);
            assert_eq!(placed.len(), inputs.len());
            assert!(
                placed.iter().any(|item| item.index == 2 && item.selected),
                "selected part must remain labeled at {vw}x{vh}"
            );
            for (i, a) in placed.iter().enumerate() {
                assert!(
                    a.box_origin[0] >= 0.
                        && a.box_origin[1] >= 0.
                        && a.box_origin[0] + a.box_size[0] <= vw + 0.01
                        && a.box_origin[1] + a.box_size[1] <= vh + 0.01,
                    "callout {} out of bounds at {vw}x{vh}: {:?}",
                    a.index,
                    a
                );
                for b in &placed[i + 1..] {
                    assert!(
                        !rects_overlap(a, b),
                        "callouts {} and {} overlap at {vw}x{vh}: {a:?} vs {b:?}",
                        a.index,
                        b.index
                    );
                }
                if vw >= 625. {
                    for b in &placed {
                        if a.index == b.index {
                            continue;
                        }
                        assert!(
                            !segment_hits_rect(a.anchor, a.knee, b)
                                && !segment_hits_rect(a.knee, a.edge, b),
                            "leader for {} crosses {} at {vw}x{vh}: {a:?} vs {b:?}",
                            a.index,
                            b.index
                        );
                    }
                }
            }
        }
    }
}
