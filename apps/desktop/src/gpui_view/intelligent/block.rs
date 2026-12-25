use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    rc::Rc,
};

use gpui::{
    AnyElement, App, Bounds, Div, FontWeight, Global, IntoElement, Role, ScrollHandle, Stateful,
    Window, WindowId, canvas, div, point, prelude::*, px, relative, rgb, size,
};
use ycoding_client::atelier::{
    Block, BlockState,
    eval::{self, Evaluation, State},
    spec::{Control, Expr, Input, Kind, Property, Spec, Value, View, ViewBody},
};

use super::{
    Ask, Store,
    controls::{Step, Track, track},
    layout,
    scene::{self, Built},
    viewer::Viewer,
    viewport::{inspect, viewport},
};
use crate::{
    gpui_host::shell,
    gpui_view::{SceneProbe, action_button_with_context},
    presentation::ShellPalette,
    view::safe_text,
};

#[derive(IntoElement)]
pub(crate) struct BlockView {
    pub store: Store,
    pub key: String,
    pub block: Block,
    pub palette: ShellPalette,
    pub stale: bool,
}

struct FocusStageTarget {
    scroll: ScrollHandle,
    session: String,
    key: String,
    allow: bool,
}

#[derive(Default)]
struct FocusStageState {
    active: HashMap<WindowId, FocusStageTarget>,
    settled: HashSet<(WindowId, String, String)>,
}

#[derive(Default)]
struct FocusStageReveal(RefCell<FocusStageState>);

impl Global for FocusStageReveal {}

type Change = Rc<dyn Fn(&mut super::assembly::Inspection, &super::assembly::Assembly, f32)>;

pub(super) fn mapped_display(
    spec: &Spec,
    values: &State,
    evaluation: &Evaluation,
    input: &str,
) -> Option<String> {
    let node = spec.nodes.iter().find(|node| {
        matches!(&node.expr, Expr::Lookup(key, ..) if matches!(key.as_ref(), Expr::Ref(id) if id == input))
    })?;
    let shown = eval::display(spec, values, evaluation, &node.id)?;
    Some(format!("{} {shown}", node.label))
}

fn kind_word(kind: Kind) -> &'static str {
    match kind {
        Kind::Assembly => "3D ASSEMBLY",
        Kind::Simulator => "SIMULATION",
        Kind::Diagram => "DIAGRAM",
        Kind::Comparison => "COMPARISON",
        Kind::Process => "PROCESS",
        Kind::Tool => "TOOL",
    }
}

fn mono(text: &str, ink: u32) -> Div {
    shell::mono()
        .min_w_0()
        .text_size(px(12.))
        .line_height(px(18.))
        .text_color(rgb(ink))
        .child(safe_text(text))
}

fn probe(id: String) -> Stateful<Div> {
    div()
        .id(id.clone())
        .scene_probe(&id)
        .debug_selector(move || id)
}

#[derive(IntoElement)]
struct RolloutMore {
    id: String,
    content: Vec<gpui::AnyElement>,
    palette: ShellPalette,
}

impl gpui::RenderOnce for RolloutMore {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Self {
            id,
            content,
            palette,
        } = self;
        let open = window.use_keyed_state(gpui::SharedString::from(id.clone()), cx, |_, _| false);
        let shown = *open.read(cx);
        div()
            .flex()
            .flex_wrap()
            .justify_end()
            .items_center()
            .gap_1()
            .child(button(
                id,
                if shown { "Less" } else { "More" },
                "More scenario actions".to_owned(),
                Some(shown),
                palette,
                move |cx| {
                    open.update(cx, |open, cx| {
                        *open = !*open;
                        cx.notify();
                    });
                },
            ))
            .when(shown, |row| row.children(content))
    }
}

fn button(
    id: String,
    text: &str,
    label: String,
    pressed: Option<bool>,
    palette: ShellPalette,
    activate: impl Fn(&mut App) + 'static,
) -> Stateful<Div> {
    shell::text_action(
        action_button_with_context(id, text.to_owned(), label, pressed, Rc::new(activate)),
        palette,
    )
}

fn ask_chip(store: &Store, ask: Ask, p: ShellPalette, detached: Option<String>) -> Stateful<Div> {
    let (store, remove) = (store.clone(), ask.key.clone());
    let reason = detached.or(ask.stale);
    probe(format!("ask-chip-{}", ask.key))
        .flex()
        .items_center()
        .gap_1()
        .px_2()
        .rounded(px(6.))
        .bg(rgb(p.recess))
        .child(mono(&safe_text(&ask.label), p.ink))
        .children(reason.map(|reason| {
            probe(format!("ask-stale-{}", ask.key)).child(mono(&safe_text(&reason), p.warning_ink))
        }))
        .child(button(
            format!("ask-remove-{}", ask.key),
            "Remove",
            format!("Remove {}", safe_text(&ask.label)),
            None,
            p,
            move |cx| {
                store.remove_ask(&remove);
                cx.refresh_windows();
            },
        ))
}

pub(super) fn detached_tray(
    store: &Store,
    asks: Vec<(Ask, crate::view::AnswerTargetState)>,
    p: ShellPalette,
) -> Option<Stateful<Div>> {
    if asks.is_empty() {
        return None;
    }
    let has_unavailable = asks
        .iter()
        .any(|(_, status)| *status == crate::view::AnswerTargetState::Unavailable);
    let has_changed = asks
        .iter()
        .any(|(_, status)| *status == crate::view::AnswerTargetState::Changed);
    let (heading_probe, heading) = match (has_unavailable, has_changed) {
        (true, false) => (
            "ask-detached-unavailable",
            "The referenced answer left this conversation · your draft is kept until you remove it",
        ),
        (false, true) => (
            "ask-detached-changed",
            "The referenced answer changed · your draft is kept until you remove it",
        ),
        _ => (
            "ask-detached-mixed",
            "Some referenced answers changed or left this conversation · your draft is kept until you remove them",
        ),
    };
    let chips = asks.into_iter().map(|(ask, status)| {
        let reason = match status {
            crate::view::AnswerTargetState::Unavailable => format!(
                "{} is no longer in this conversation · remove or reselect",
                ask.label
            ),
            crate::view::AnswerTargetState::Changed => {
                format!("{} changed in the answer · remove or reselect", ask.label)
            }
            crate::view::AnswerTargetState::Current => unreachable!(),
        };
        ask_chip(store, ask, p, Some(reason))
    });
    Some(
        probe("ask-detached".into())
            .role(Role::Group)
            .aria_label("Context that can no longer be sent")
            .flex()
            .flex_col()
            .gap_1()
            .child(probe(heading_probe.into()).child(mono(heading, p.warning_ink)))
            .child(div().flex().flex_wrap().gap_1().children(chips)),
    )
}

#[derive(Clone, Copy)]
enum AssemblyIcon {
    BookmarkPlus,
    Bookmark,
    Reset,
    Expand,
    Collapse,
    Minus,
    Plus,
    Eye,
    EyeOff,
}

fn assembly_icon(icon: AssemblyIcon, dimension: f32, color: u32) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, (), window, _| {
            let origin = bounds.origin;
            let scale = dimension / 16.;
            let p = |x: f32, y: f32| origin + point(px(x * scale), px(y * scale));
            let radii = |r: f32| point(px(r * scale), px(r * scale));
            let mut path = gpui::PathBuilder::stroke(px(1.4 * scale.max(0.75)));
            match icon {
                AssemblyIcon::Bookmark | AssemblyIcon::BookmarkPlus => {
                    path.move_to(p(4., 2.5));
                    path.line_to(p(12., 2.5));
                    path.line_to(p(12., 13.5));
                    path.line_to(p(8., 10.6));
                    path.line_to(p(4., 13.5));
                    path.close();
                    if matches!(icon, AssemblyIcon::BookmarkPlus) {
                        path.move_to(p(8., 4.6));
                        path.line_to(p(8., 8.6));
                        path.move_to(p(6., 6.6));
                        path.line_to(p(10., 6.6));
                    }
                }
                AssemblyIcon::Reset => {
                    path.move_to(p(3., 7.5));
                    path.arc_to(radii(5.), px(0.), true, true, p(8., 13.));
                    path.move_to(p(3., 3.5));
                    path.line_to(p(3., 7.5));
                    path.line_to(p(7., 7.5));
                }
                AssemblyIcon::Expand => {
                    path.move_to(p(9.5, 2.5));
                    path.line_to(p(13.5, 2.5));
                    path.line_to(p(13.5, 6.5));
                    path.move_to(p(13.5, 2.5));
                    path.line_to(p(9., 7.));
                    path.move_to(p(6.5, 13.5));
                    path.line_to(p(2.5, 13.5));
                    path.line_to(p(2.5, 9.5));
                    path.move_to(p(2.5, 13.5));
                    path.line_to(p(7., 9.));
                }
                AssemblyIcon::Collapse => {
                    path.move_to(p(13.5, 6.5));
                    path.line_to(p(9.5, 6.5));
                    path.line_to(p(9.5, 2.5));
                    path.move_to(p(9.5, 6.5));
                    path.line_to(p(13.5, 2.5));
                    path.move_to(p(2.5, 9.5));
                    path.line_to(p(6.5, 9.5));
                    path.line_to(p(6.5, 13.5));
                    path.move_to(p(6.5, 9.5));
                    path.line_to(p(2.5, 13.5));
                }
                AssemblyIcon::Minus => {
                    path.move_to(p(3.5, 8.));
                    path.line_to(p(12.5, 8.));
                }
                AssemblyIcon::Plus => {
                    path.move_to(p(8., 3.5));
                    path.line_to(p(8., 12.5));
                    path.move_to(p(3.5, 8.));
                    path.line_to(p(12.5, 8.));
                }
                AssemblyIcon::Eye | AssemblyIcon::EyeOff => {
                    path.move_to(p(1.6, 8.));
                    path.arc_to(radii(8.2), px(0.), false, true, p(14.4, 8.));
                    path.arc_to(radii(8.2), px(0.), false, true, p(1.6, 8.));
                    path.move_to(p(9.8, 8.));
                    path.arc_to(radii(1.8), px(0.), true, true, p(6.2, 8.));
                    path.arc_to(radii(1.8), px(0.), true, true, p(9.8, 8.));
                    if matches!(icon, AssemblyIcon::EyeOff) {
                        path.move_to(p(2.5, 2.5));
                        path.line_to(p(13.5, 13.5));
                    }
                }
            }
            if let Ok(path) = path.build() {
                window.paint_path(path, rgb(color));
            }
        },
    )
    .size(px(dimension))
    .flex_none()
}

fn icon_button(
    id: String,
    icon: AssemblyIcon,
    label: String,
    pressed: Option<bool>,
    palette: ShellPalette,
    ink: u32,
    activate: impl Fn(&mut App) + 'static,
) -> Stateful<Div> {
    action_button_with_context(
        id,
        assembly_icon(icon, 16., ink),
        label,
        pressed,
        Rc::new(activate),
    )
    .flex()
    .items_center()
    .justify_center()
    .w(px(30.))
    .h(px(30.))
    .px_0()
    .py_0()
    .rounded(px(8.))
    .border_1()
    .border_color(gpui::transparent_black())
    .hover(move |style| style.bg(rgb(palette.hover)))
    .active(move |style| style.bg(rgb(palette.selected)))
    .focus_visible(move |style| {
        style
            .border_color(rgb(palette.focus))
            .shadow(shell::glow(palette))
    })
}

fn number(value: Option<&Value>) -> Option<f64> {
    match value {
        Some(Value::Number(number)) => Some(*number),
        _ => None,
    }
}

impl RenderOnce for BlockView {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        if self.block.spec.scene.is_none() {
            return self.draw(None, window, cx);
        }
        let viewer = Viewer::for_answer(&self.key, window, cx);
        let card = self.draw(Some(&viewer), window, cx);
        viewer.present(&self, card, window, cx)
    }
}

impl BlockView {
    pub(crate) fn clear_focus_stage_reveal(window: &Window, cx: &mut App) {
        if let Some(state) = cx.try_global::<FocusStageReveal>() {
            state
                .0
                .borrow_mut()
                .active
                .remove(&window.window_handle().window_id());
        }
    }

    pub(crate) fn reset_focus_stage_reveal(window: &Window, cx: &mut App) {
        let id = window.window_handle().window_id();
        if let Some(state) = cx.try_global::<FocusStageReveal>() {
            let mut state = state.0.borrow_mut();
            state.active.remove(&id);
            state.settled.retain(|(window_id, _, _)| *window_id != id);
        }
    }

    pub(crate) fn set_focus_stage_reveal(
        window: &Window,
        cx: &mut App,
        scroll: ScrollHandle,
        session: String,
        key: String,
        allow: bool,
    ) {
        if !cx.has_global::<FocusStageReveal>() {
            cx.set_global(FocusStageReveal::default());
        }
        if let Some(state) = cx.try_global::<FocusStageReveal>() {
            state.0.borrow_mut().active.insert(
                window.window_handle().window_id(),
                FocusStageTarget {
                    scroll,
                    session,
                    key,
                    allow,
                },
            );
        }
    }

    fn focus_stage_reveal_canvas(&self) -> impl IntoElement {
        let key = self.key.clone();
        let rollout = self.block.spec.scene.is_none();
        let preserve = rollout && (self.stale || self.store.0.borrow().streaming);
        canvas(
            |_, _, _| (),
            move |bounds, (), window, cx| {
                let window_id = window.window_handle().window_id();
                let Some(global) = cx.try_global::<FocusStageReveal>() else {
                    return;
                };
                let mut state = global.0.borrow_mut();
                let Some(target) = state.active.get(&window_id) else {
                    return;
                };
                if target.key != key {
                    return;
                }
                let area = target.scroll.bounds();
                if f32::from(area.size.height) <= 0. || f32::from(bounds.size.height) <= 0. {
                    return;
                }
                let settled_key = (window_id, target.session.clone(), key.clone());
                let scroll = target.scroll.clone();
                let allow = target.allow
                    && !preserve
                    && (!rollout || scroll.max_offset().y + scroll.offset().y <= px(24.));
                if !state.settled.insert(settled_key) || !allow {
                    return;
                }
                drop(state);
                let pad = 8.;
                let visible_top = f32::from(area.top());
                let visible_bottom = f32::from(area.bottom());
                let stage_top = f32::from(bounds.top());
                let stage_bottom = f32::from(bounds.bottom());
                let mut offset = scroll.offset();
                let current_y = f32::from(offset.y);
                let min_y = (-f32::from(scroll.max_offset().y)).min(0.);
                let stage_h = stage_bottom - stage_top;
                let next_y = if stage_bottom > visible_bottom || stage_top < visible_top {
                    let target_top = (visible_bottom - stage_h - pad).max(visible_top);
                    (current_y + (target_top - stage_top)).clamp(min_y, 0.)
                } else {
                    current_y
                };
                if (next_y - current_y).abs() > 0.5 {
                    offset.y = px(next_y);
                    scroll.set_offset(offset);
                    window.on_next_frame(|window, _| window.refresh());
                }
            },
        )
        .absolute()
        .inset_0()
    }

    fn id(&self, part: &str) -> String {
        format!("{part}-{}", self.key)
    }

    fn change(&self, input: &str, value: Value) -> impl Fn(&mut App) + 'static {
        let (store, key, input) = (self.store.clone(), self.key.clone(), input.to_owned());
        let spec = self.block.spec.clone();
        move |cx| {
            store.set(&key, &spec, &input, value);
            cx.refresh_windows();
        }
    }

    fn entry(
        &self,
        input: &Input,
        current: String,
        unit: &str,
        inline: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> Div {
        let p = self.palette;
        let id = format!("entry-{}-{}", self.key, input.id);
        let focus = window
            .use_keyed_state(format!("{id}-focus"), cx, |_, cx| {
                cx.focus_handle().tab_stop(true)
            })
            .read(cx)
            .clone();
        let entry = self.store.entry(&self.key, &input.id);
        let editing = entry.draft.is_some();
        let text = entry.draft.unwrap_or(current);
        let (store, key, input_id, spec) = (
            self.store.clone(),
            self.key.clone(),
            input.id.clone(),
            self.block.spec.clone(),
        );
        let focus_on_click = focus.clone();
        div()
            .flex()
            .items_center()
            .gap_2()
            .when(!inline, |row| {
                row.child(mono("Exact", p.tertiary_ink).flex_none())
            })
            .child(
                div()
                    .id(id.clone())
                    .debug_selector({
                        let id = id.clone();
                        move || id
                    })
                    .role(Role::TextInput)
                    .aria_label(format!(
                        "{} exact value{}. Type a number and press Return.",
                        safe_text(&input.label),
                        if unit.is_empty() {
                            String::new()
                        } else {
                            format!(" in {unit}")
                        }
                    ))
                    .track_focus(&focus)
                    .min_w(px(if inline { 44. } else { 72. }))
                    .px_2()
                    .py(px(2.))
                    .rounded(px(4.))
                    .border_1()
                    .border_color(rgb(if editing { p.focus } else { p.divider }))
                    .focus(move |style| style.border_color(rgb(p.focus)))
                    .bg(rgb(p.recess))
                    .on_mouse_down(gpui::MouseButton::Left, move |_, window, cx| {
                        window.focus(&focus_on_click, cx);
                        cx.stop_propagation();
                    })
                    .on_key_down(move |event, _, cx| {
                        let key_name = event.keystroke.key.as_str();
                        match key_name {
                            "enter" => store.commit_entry(&key, &spec, &input_id),
                            "escape" => store.cancel_entry(&key, &input_id),
                            "backspace" => store.edit_entry(&key, &input_id, |draft| {
                                draft.pop();
                            }),
                            typed
                                if typed.len() == 1
                                    && typed
                                        .chars()
                                        .all(|c| c.is_ascii_digit() || c == '.' || c == '-') =>
                            {
                                store.edit_entry(&key, &input_id, |draft| {
                                    if draft.len() < 24 {
                                        draft.push_str(typed)
                                    }
                                })
                            }
                            _ => return,
                        }
                        cx.stop_propagation();
                        cx.refresh_windows();
                    })
                    .child(
                        probe(format!("{id}={text}"))
                            .child(mono(&text, if inline { p.accent_graphic } else { p.ink })),
                    ),
            )
            .when(!unit.is_empty(), |row| {
                row.child(
                    probe(format!("entry-unit-{}-{}={unit}", self.key, input.id))
                        .child(mono(unit, p.secondary_ink)),
                )
            })
            .children(entry.note.map(|note| {
                probe(format!("entry-note-{}-{}={note}", self.key, input.id))
                    .child(mono(&note, p.warning_ink))
            }))
    }

    fn header(
        &self,
        live_view: Option<usize>,
        revision: u32,
        frame: layout::Frame,
        rollout: bool,
        viewer: Option<&Viewer>,
    ) -> Div {
        let p = self.palette;
        let spec = &self.block.spec;
        let state = match &self.block.state {
            BlockState::Open => None,
            BlockState::Final => None,
            BlockState::Invalid(_) => Some(("Withdrawn", p.warning_ink)),
        };
        let [top, right, bottom, left] = frame.head_pad;
        let mut header = div()
            .flex()
            .items_center()
            .flex_wrap()
            .gap_2()
            .min_h(px(frame.head_min))
            .pt(px(top))
            .pr(px(right))
            .pb(px(bottom))
            .pl(px(left))
            .border_b_1()
            .border_color(rgb(p.divider))
            .when(!rollout, |header| {
                header.child(
                    mono(
                        &format!(
                            "Generated by the assistant · illustrative · {} · r{revision}",
                            kind_word(spec.kind)
                        ),
                        p.secondary_ink,
                    )
                    .when(frame.wrap, |label| label.w_full()),
                )
            })
            .child(
                probe(format!("block-title-{}", self.key))
                    .flex_1()
                    .min_w(px(160.))
                    .when(frame.wrap, |title| title.flex_basis(relative(1.)))
                    .text_size(px(frame.title))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(safe_text(&spec.title)),
            )
            .when_some(state, |d, (word, ink)| d.child(mono(word, ink)))
            .when(self.stale, |d| d.child(mono("Stale", p.warning_ink)));
        let expanded = self.store.expanded(&self.key);
        if rollout && live_view.is_none() {
            let (store, key, spec) = (self.store.clone(), self.key.clone(), spec.clone());
            header = header.child(button(
                self.id("reset"),
                "Reset",
                format!("Reset: {}", safe_text(&spec.title)),
                None,
                p,
                move |cx| {
                    store.reset(&key, &spec);
                    cx.refresh_windows();
                },
            ));
        }
        let verb = match (expanded, viewer.is_some()) {
            (true, true) => "Return to answer",
            (true, false) => "Collapse",
            (false, _) => "Expand",
        };
        let (store, key) = (self.store.clone(), self.key.clone());
        header = header.child(
            button(
                self.id("expand"),
                verb,
                format!("{verb} {}", safe_text(&spec.title)),
                Some(expanded),
                p,
                move |cx| {
                    store.toggle_expanded(&key);
                    cx.refresh_windows();
                },
            )
            .when_some(viewer, |control, viewer| {
                control.track_focus(&viewer.opener)
            }),
        );
        if let Some(number) = live_view {
            let (store, key) = (self.store.clone(), self.key.clone());
            header = header
                .child(mono(
                    &format!("Viewing saved scenario {number}"),
                    p.warning_ink,
                ))
                .child(button(
                    self.id("live"),
                    "Back to live",
                    "Leave the preview and return to the live scenario".into(),
                    None,
                    p,
                    move |cx| {
                        store.view_saved(&key, None);
                        cx.refresh_windows();
                    },
                ));
        }
        header
    }

    fn interrupted_banner(&self) -> Option<Stateful<Div>> {
        let reason = match &self.block.state {
            BlockState::Invalid(reason) if !reason.trim().is_empty() => reason.clone(),
            _ if self.block.issue.is_some() => self
                .store
                .notice(&self.key)
                .unwrap_or_else(|| "The update ended before it was complete.".to_owned()),
            _ => return None,
        };
        let p = self.palette;
        let (store, key) = (self.store.clone(), self.key.clone());
        let retry_id = format!("retry-update-{}", self.key);
        Some(
            probe(format!("interrupted-update-{}", self.key))
                .role(Role::Alert)
                .flex()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap_2()
                .mx_3()
                .mt_2()
                .px_3()
                .py_2()
                .rounded(px(6.))
                .border_1()
                .border_color(rgb(p.warning_graphic))
                .bg(rgb(p.warning_tonal))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w_0()
                        .gap_1()
                        .child(
                            div()
                                .text_size(px(12.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(p.warning_ink))
                                .child("Update failed. Your last view is still here."),
                        )
                        .child(mono(&reason, p.warning_ink)),
                )
                .child(button(
                    retry_id,
                    "Retry",
                    format!("Retry updating {}", safe_text(&self.block.spec.title)),
                    None,
                    p,
                    move |cx| {
                        store.retry_update(&key);
                        cx.refresh_windows();
                    },
                )),
        )
    }

    fn scene(
        &self,
        built: Rc<Built>,
        height: f32,
        viewer: &Viewer,
        window: &mut Window,
        cx: &mut App,
    ) -> Div {
        let p = self.palette;
        let mut inspection = self.store.inspection(&self.key);
        if !crate::gpui_view::frame_motion()
            && (inspection.glide.is_some() || inspection.camera_glide.is_some())
        {
            inspect(&self.store, &self.key, &built, |i, _, _| i.land());
            inspection = self.store.inspection(&self.key);
        }
        let assembly = &built.assembly;
        let act = |name: &str, text: &str, pressed: Option<bool>, change: Change| {
            let (store, key, built) = (self.store.clone(), self.key.clone(), built.clone());
            button(
                self.id(name),
                text,
                format!("{text}: {}", safe_text(&self.block.spec.title)),
                pressed,
                p,
                move |cx| {
                    inspect(&store, &key, &built, |inspection, _, aspect| {
                        change(inspection, &built.assembly, aspect)
                    });
                    cx.refresh_windows();
                },
            )
        };
        let selected = inspection.selected.clone();
        let mut tools = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_1()
            .child(act(
                "fit",
                "Fit",
                None,
                Rc::new(|i, a, aspect| {
                    i.fit(
                        a,
                        aspect,
                        super::motion::now_ms(),
                        crate::gpui_view::frame_motion(),
                    )
                }),
            ))
            .child(act(
                "reset-view",
                "Reset view",
                None,
                Rc::new(|i, a, aspect| {
                    i.reset_view(
                        a.home(aspect),
                        super::motion::now_ms(),
                        crate::gpui_view::frame_motion(),
                    )
                }),
            ));
        if let Some(id) = selected.clone() {
            let (store, key, hide) = (self.store.clone(), self.key.clone(), id);
            tools = tools
                .child(act(
                    "isolate",
                    "Isolate",
                    Some(inspection.isolated),
                    Rc::new(|i, _, _| i.isolated = !i.isolated),
                ))
                .child(button(
                    self.id("hide"),
                    "Hide",
                    format!("Hide: {}", safe_text(&self.block.spec.title)),
                    None,
                    p,
                    move |cx| {
                        store.hide_part(&key, &hide);
                        cx.refresh_windows();
                    },
                ));
        }
        tools = tools
            .child(act(
                "show-all",
                "Show all",
                None,
                Rc::new(|i, _, _| i.show_all()),
            ))
            .child(act(
                "restore",
                "Restore assembly",
                None,
                Rc::new(|i, _, _| {
                    i.restore(super::motion::now_ms(), crate::gpui_view::frame_motion())
                }),
            ))
            .child(act(
                "assemble",
                if inspection.explode > 0.5 {
                    "Assemble"
                } else {
                    "Explode"
                },
                None,
                Rc::new(|i, _, _| {
                    let target = if i.explode > 0.5 { 0. } else { 1. };
                    i.glide_explode(
                        target,
                        super::motion::now_ms(),
                        super::motion::ASSEMBLE_MS,
                        crate::gpui_view::frame_motion(),
                    )
                }),
            ));
        let explode = inspection.explode;
        let percent = (explode * 100.).round();
        let (store, key, b) = (self.store.clone(), self.key.clone(), built.clone());
        let (store2, key2, b2) = (self.store.clone(), self.key.clone(), built.clone());
        let separation = div()
            .flex()
            .items_center()
            .gap_2()
            .child(mono("Separation", p.secondary_ink).flex_none())
            .child(div().flex_1().min_w_0().child(track(
                Track {
                    id: self.id("explode"),
                    label: "Separation of parts".into(),
                    value_text: format!("{percent} percent"),
                    value: f64::from(percent),
                    range: (0., 100., 1.),
                    fraction: explode,
                    stops: vec![],
                    disabled: false,
                    set: Rc::new(move |fraction, _, _| {
                        inspect(&store, &key, &b, |i, _, _| {
                            i.glide = None;
                            i.explode = (fraction * 100.).round() / 100.
                        })
                    }),
                    nudge: Rc::new(move |step, _, _| {
                        inspect(&store2, &key2, &b2, |i, _, _| {
                            i.glide = None;
                            i.explode = match step {
                                Step::Down => i.explode - 0.01,
                                Step::Up => i.explode + 0.01,
                                Step::PageDown => i.explode - 0.1,
                                Step::PageUp => i.explode + 0.1,
                                Step::Start => 0.,
                                Step::End => 1.,
                            }
                            .clamp(0., 1.);
                            i.explode = (i.explode * 100.).round() / 100.;
                        })
                    }),
                },
                p,
                window,
                cx,
            )))
            .child(
                probe(format!("explode-value-{}={percent:.0} %", self.key))
                    .child(mono(&format!("{percent:.0} %"), p.ink))
                    .w(px(44.))
                    .flex_none(),
            );
        let camera = built.assembly.camera(&inspection, 1.);
        let separation = separation.child(
            probe(format!(
                "camera-{}=yaw:{:.2},pitch:{:.2}",
                self.key, camera.yaw, camera.pitch
            ))
            .absolute()
            .size_0(),
        );
        let parts = div()
            .flex()
            .flex_wrap()
            .gap_1()
            .children(assembly.parts.iter().map(|part| {
                let chosen = selected.as_deref() == Some(part.id.as_str());
                let hidden = inspection.hidden.contains(&part.id);
                let highlighted = built.assembly.highlighted.contains(&part.id);
                let (store, key, built, id) = (
                    self.store.clone(),
                    self.key.clone(),
                    built.clone(),
                    part.id.clone(),
                );
                let text = if hidden {
                    format!("{} · hidden", part.name)
                } else {
                    part.name.clone()
                };
                button(
                    format!("part-{}-{}", self.key, part.id),
                    &safe_text(&text),
                    format!("Select part {}", safe_text(&part.name)),
                    Some(chosen),
                    p,
                    move |cx| {
                        let next = (!chosen).then(|| id.clone());
                        inspect(&store, &key, &built, |i, _, _| i.select(next));
                        cx.refresh_windows();
                    },
                )
                .when(chosen, |d| d.bg(rgb(p.current)))
                .when(highlighted, |d| d.border_color(rgb(p.accent_graphic)))
            }));
        let detail = selected
            .as_deref()
            .and_then(|id| assembly.index(id).map(|index| &assembly.parts[index]))
            .map(|part| {
                let related: Vec<String> = assembly
                    .related(&part.id)
                    .iter()
                    .map(|p| p.name.clone())
                    .collect();
                probe(format!("part-detail-{}", self.key))
                    .flex()
                    .flex_col()
                    .gap_1()
                    .p_2()
                    .rounded(px(6.))
                    .bg(rgb(p.recess))
                    .child(
                        probe(format!("part-detail-{}-{}", self.key, part.id))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(safe_text(&part.name)),
                    )
                    .when(!part.summary.is_empty(), |d| {
                        d.child(
                            div()
                                .text_color(rgb(p.secondary_ink))
                                .child(safe_text(&part.summary)),
                        )
                    })
                    .when(!related.is_empty(), |d| {
                        d.child(mono(
                            &format!("Connected: {}", related.join(", ")),
                            p.secondary_ink,
                        ))
                    })
                    .child({
                        let (store, key, block, id) = (
                            self.store.clone(),
                            self.key.clone(),
                            self.block.clone(),
                            part.id.clone(),
                        );
                        button(
                            format!("ask-part-{}", self.key),
                            &format!("Ask about {}", safe_text(&part.name)),
                            format!("Ask about {}", safe_text(&part.name)),
                            None,
                            p,
                            move |cx| {
                                store.ask_part(&key, &block, &id);
                                cx.refresh_windows();
                            },
                        )
                    })
            });
        let mut column = div()
            .flex()
            .flex_col()
            .gap_2()
            .min_w_0()
            .child(
                div()
                    .relative()
                    .w_full()
                    .child(viewport(self, built.clone(), height, viewer.scene.clone()))
                    .when(!self.store.expanded(&self.key), |stage| {
                        stage.child(self.focus_stage_reveal_canvas())
                    }),
            )
            .child(mono(
                &format!(
                    "Illustrative reconstruction from the answer · dimensions in {}",
                    built.units
                ),
                p.tertiary_ink,
            ))
            .child(tools)
            .child(separation);
        if let Some(bar) = self.hidden_parts_bar(&built, &inspection) {
            column = column.child(bar);
        }
        if !built.missing.is_empty() {
            column = column.child(mono(
                &format!(
                    "Geometry unavailable for {}; listed below without a shape. {}",
                    built.missing.join(", "),
                    built.reasons.join(" ")
                ),
                p.warning_ink,
            ));
        }
        column.children(detail).child(
            probe(format!("parts-{}", self.key))
                .role(Role::List)
                .aria_label("Parts")
                .child(parts),
        )
    }

    fn hidden_parts_bar(
        &self,
        built: &Rc<Built>,
        inspection: &super::assembly::Inspection,
    ) -> Option<Stateful<Div>> {
        if inspection.hidden.is_empty() && !inspection.isolated {
            return None;
        }
        let p = self.palette;
        let hidden_buttons = built
            .assembly
            .parts
            .iter()
            .filter(|part| inspection.hidden.contains(&part.id))
            .map(|part| {
                let (store, key, id) = (self.store.clone(), self.key.clone(), part.id.clone());
                button(
                    format!("show-part-{}-{}", self.key, part.id),
                    &format!("Show {}", safe_text(&part.name)),
                    format!("Show hidden part {}", safe_text(&part.name)),
                    None,
                    p,
                    move |cx| {
                        store.unhide_part(&key, &id);
                        cx.refresh_windows();
                    },
                )
            })
            .collect::<Vec<_>>();
        let (store, key, built_all) = (self.store.clone(), self.key.clone(), built.clone());
        let mut bar = probe(format!("hidden-parts-{}", self.key))
            .flex()
            .flex_wrap()
            .items_center()
            .gap_1();
        if hidden_buttons.is_empty() {
            bar = bar.child(mono("Showing the selected part only", p.secondary_ink));
        } else {
            bar = bar
                .child(mono("Hidden:", p.secondary_ink))
                .children(hidden_buttons);
        }
        Some(bar.child(button(
            format!("restore-hidden-{}", self.key),
            "Show all",
            "Show all hidden parts".into(),
            None,
            p,
            move |cx| {
                inspect(&store, &key, &built_all, |i, _, _| i.show_all());
                cx.refresh_windows();
            },
        )))
    }

    #[allow(clippy::too_many_arguments)]
    fn assembly_card(
        &self,
        built: Rc<Built>,
        viewing: Option<usize>,
        revision: u32,
        width: f32,
        window_height: f32,
        expanded: bool,
        viewer: &Viewer,
        window: &mut Window,
        cx: &mut App,
    ) -> Stateful<Div> {
        let p = self.palette;
        let spec = &self.block.spec;
        let mut inspection = self.store.inspection(&self.key);
        if !crate::gpui_view::frame_motion()
            && (inspection.glide.is_some() || inspection.camera_glide.is_some())
        {
            inspect(&self.store, &self.key, &built, |i, _, _| i.land());
            inspection = self.store.inspection(&self.key);
        }
        let assembly = &built.assembly;
        let selected = inspection.selected.clone();
        let compact = width <= 640.;
        let stage_height = if expanded && compact {
            (window_height * 0.46).max(240.)
        } else if expanded {
            295.
        } else if compact || window_height <= layout::COMPACT_WINDOW {
            240.
        } else {
            330.
        };
        let state_badge = match &self.block.state {
            BlockState::Invalid(_) => Some(("Withdrawn", p.warning_ink)),
            _ => None,
        };
        let mut header = probe(format!("assembly-header-{}", self.key))
            .flex()
            .items_center()
            .flex_wrap()
            .gap_2()
            .min_h(px(57.))
            .pl(px(if compact { 12. } else { 20. }))
            .pr(px(if compact { 10. } else { 14. }))
            .border_b_1()
            .border_color(rgb(p.divider))
            .child(
                div()
                    .flex_1()
                    .min_w(px(160.))
                    .text_size(px(if compact { 15. } else { 17. }))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(safe_text(&spec.title)),
            )
            .when_some(state_badge, |d, (word, ink)| d.child(mono(word, ink)))
            .when(self.stale, |d| d.child(mono("Stale", p.warning_ink)));
        if let Some(number) = viewing {
            let (store, key) = (self.store.clone(), self.key.clone());
            header = header
                .child(mono(
                    &format!("Viewing saved scenario {number}"),
                    p.warning_ink,
                ))
                .child(button(
                    self.id("live"),
                    "Back to live",
                    "Leave the preview and return to the live scenario".into(),
                    None,
                    p,
                    move |cx| {
                        store.view_saved(&key, None);
                        cx.refresh_windows();
                    },
                ));
        }
        let mut tools = div().flex().items_center().gap_1().flex_none().ml_auto();
        if viewing.is_none() {
            let (store, key) = (self.store.clone(), self.key.clone());
            tools = tools.child(icon_button(
                self.id("save"),
                AssemblyIcon::BookmarkPlus,
                "Save this view".into(),
                None,
                p,
                p.secondary_ink,
                move |cx| {
                    store.save(&key);
                    cx.refresh_windows();
                },
            ));
        }
        {
            let (store, key, built_reset) = (self.store.clone(), self.key.clone(), built.clone());
            tools = tools.child(icon_button(
                self.id("reset-view"),
                AssemblyIcon::Reset,
                "Reset view".into(),
                None,
                p,
                p.secondary_ink,
                move |cx| {
                    let now = super::motion::now_ms();
                    let animate = crate::gpui_view::frame_motion();
                    store.with(&key, |live, _| {
                        live.inspecting = None;
                        live.inspection.restore(now, animate);
                        live.inspection.select(live.initial.clone());
                    });
                    inspect(&store, &key, &built_reset, |i, home, _| {
                        i.reset_view(home, now, animate)
                    });
                    cx.refresh_windows();
                },
            ));
        }
        {
            let (store, key) = (self.store.clone(), self.key.clone());
            let (icon, label) = if expanded {
                (AssemblyIcon::Collapse, "Return to answer")
            } else {
                (AssemblyIcon::Expand, "Expand viewer")
            };
            tools = tools.child(
                icon_button(
                    self.id("expand"),
                    icon,
                    label.into(),
                    Some(expanded),
                    p,
                    p.secondary_ink,
                    move |cx| {
                        store.toggle_expanded(&key);
                        cx.refresh_windows();
                    },
                )
                .track_focus(&viewer.opener),
            );
        }
        header = header.child(tools);

        let (store_out, key_out, built_out) = (self.store.clone(), self.key.clone(), built.clone());
        let (store_in, key_in, built_in) = (self.store.clone(), self.key.clone(), built.clone());
        let camera_tools = div()
            .flex()
            .items_center()
            .bg(rgb(p.sheet))
            .rounded(px(10.))
            .border_1()
            .border_color(rgb(p.divider))
            .child(icon_button(
                self.id("zoom-out"),
                AssemblyIcon::Minus,
                "Zoom out".into(),
                None,
                p,
                p.ink,
                move |cx| {
                    inspect(&store_out, &key_out, &built_out, |i, home, _| {
                        i.zoom(home, 1. / 1.2)
                    });
                    cx.refresh_windows();
                },
            ))
            .child(icon_button(
                self.id("zoom-in"),
                AssemblyIcon::Plus,
                "Zoom in".into(),
                None,
                p,
                p.ink,
                move |cx| {
                    inspect(&store_in, &key_in, &built_in, |i, home, _| {
                        i.zoom(home, 1.2)
                    });
                    cx.refresh_windows();
                },
            ));
        let camera = built.assembly.camera(&inspection, 1.);
        let stage = probe(format!("assembly-stage-{}", self.key))
            .relative()
            .min_w_0()
            .min_h(px(stage_height))
            .bg(rgb(p.recess))
            .child(
                viewport(self, built.clone(), stage_height, viewer.scene.clone())
                    .when(expanded && !compact, |scene| {
                        scene.absolute().inset_0().h_full()
                    }),
            )
            .when(!expanded, |stage| {
                stage.child(self.focus_stage_reveal_canvas())
            })
            .child(
                div()
                    .absolute()
                    .bottom(px(16.))
                    .left(px(17.))
                    .child(mono("Drag to rotate", p.tertiary_ink)),
            )
            .child(
                div()
                    .absolute()
                    .bottom(px(11.))
                    .right(px(11.))
                    .child(camera_tools),
            )
            .child(
                probe(format!(
                    "camera-{}=yaw:{:.2},pitch:{:.2}",
                    self.key, camera.yaw, camera.pitch
                ))
                .absolute()
                .size_0(),
            );

        let explode = inspection.explode;
        let percent = (explode * 100.).round();
        let (store_s, key_s, b_s) = (self.store.clone(), self.key.clone(), built.clone());
        let (store_n, key_n, b_n) = (self.store.clone(), self.key.clone(), built.clone());
        let explode_head = div()
            .flex()
            .items_center()
            .justify_between()
            .child(
                div()
                    .text_size(px(13.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Explode"),
            )
            .child(
                probe(format!("explode-value-{}={percent:.0} %", self.key))
                    .child(mono(&format!("{percent:.0}%"), p.secondary_ink)),
            );
        let explode_slider = track(
            Track {
                id: self.id("explode"),
                label: "Separation of parts".into(),
                value_text: format!("{percent} percent"),
                value: f64::from(percent),
                range: (0., 100., 1.),
                fraction: explode,
                stops: vec![],
                disabled: false,
                set: Rc::new(move |fraction, _, _| {
                    inspect(&store_s, &key_s, &b_s, |i, _, _| {
                        i.glide = None;
                        i.explode = (fraction * 100.).round() / 100.
                    })
                }),
                nudge: Rc::new(move |step, _, _| {
                    inspect(&store_n, &key_n, &b_n, |i, _, _| {
                        i.glide = None;
                        i.explode = match step {
                            Step::Down => i.explode - 0.01,
                            Step::Up => i.explode + 0.01,
                            Step::PageDown => i.explode - 0.1,
                            Step::PageUp => i.explode + 0.1,
                            Step::Start => 0.,
                            Step::End => 1.,
                        }
                        .clamp(0., 1.);
                        i.explode = (i.explode * 100.).round() / 100.;
                    })
                }),
            },
            p,
            window,
            cx,
        );
        let strip = compact && expanded;
        let part_rows = assembly.parts.iter().map(|part| {
            let chosen = selected.as_deref() == Some(part.id.as_str());
            let hidden = inspection.hidden.contains(&part.id);
            let highlighted = built.assembly.highlighted.contains(&part.id);
            let (store_sel, key_sel, built_sel, id_sel) = (
                self.store.clone(),
                self.key.clone(),
                built.clone(),
                part.id.clone(),
            );
            let (store_eye, key_eye, id_eye) =
                (self.store.clone(), self.key.clone(), part.id.clone());
            let select_button = action_button_with_context(
                format!("part-{}-{}", self.key, part.id),
                div()
                    .w_full()
                    .text_size(px(14.))
                    .text_color(rgb(if chosen {
                        p.accent_graphic
                    } else if hidden {
                        p.tertiary_ink
                    } else {
                        p.secondary_ink
                    }))
                    .child(safe_text(&part.name)),
                format!("Select part {}", safe_text(&part.name)),
                Some(chosen),
                Rc::new(move |cx| {
                    if hidden {
                        store_sel.unhide_part(&key_sel, &id_sel);
                        inspect(&store_sel, &key_sel, &built_sel, |i, _, _| {
                            i.select(Some(id_sel.clone()))
                        });
                    } else {
                        let next = (!chosen).then(|| id_sel.clone());
                        inspect(&store_sel, &key_sel, &built_sel, |i, _, _| i.select(next));
                    }
                    cx.refresh_windows();
                }),
            )
            .flex()
            .flex_1()
            .min_w_0()
            .items_center()
            .justify_start()
            .px(px(9.))
            .py(px(6.))
            .rounded(px(8.))
            .border_1()
            .border_color(if highlighted {
                gpui::Hsla::from(rgb(p.accent_graphic))
            } else {
                gpui::transparent_black()
            })
            .when(chosen, |d| d.bg(shell::alpha(p.accent_graphic, 0.09)))
            .hover(move |style| style.bg(rgb(p.hover)))
            .focus_visible(move |style| style.border_color(rgb(p.focus)).shadow(shell::glow(p)));
            let eye_button = icon_button(
                format!("toggle-visibility-{}-{}", self.key, part.id),
                if hidden {
                    AssemblyIcon::EyeOff
                } else {
                    AssemblyIcon::Eye
                },
                format!(
                    "{} {}",
                    if hidden { "Show" } else { "Hide" },
                    safe_text(&part.name)
                ),
                Some(hidden),
                p,
                if hidden {
                    p.tertiary_ink
                } else {
                    p.secondary_ink
                },
                move |cx| {
                    if hidden {
                        store_eye.unhide_part(&key_eye, &id_eye);
                    } else {
                        store_eye.hide_part(&key_eye, &id_eye);
                    }
                    cx.refresh_windows();
                },
            );
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_1()
                .flex_none()
                .child(select_button.when(strip, |button| button.flex_none()))
                .child(eye_button)
        });
        let inspector = probe(format!("assembly-inspector-{}", self.key))
            .flex()
            .flex_col()
            .gap_2()
            .p(px(if compact { 12. } else { 15. }))
            .when(!compact, |d| {
                d.w(px(if expanded { 263. } else { 213. }))
                    .flex_none()
                    .border_l_1()
                    .border_color(rgb(p.divider))
            })
            .when(compact, |d| d.border_t_1().border_color(rgb(p.divider)))
            .when(expanded && !compact, |d| d.min_h_0().overflow_y_scroll())
            .child(explode_head)
            .child(explode_slider)
            .child(
                probe(format!("parts-{}", self.key))
                    .role(Role::List)
                    .aria_label("Parts")
                    .flex()
                    .flex_col()
                    .gap_1()
                    .flex_none()
                    .when(strip, |parts| {
                        parts.flex_row().gap(px(13.)).min_w_0().overflow_x_scroll()
                    })
                    .children(part_rows),
            );
        let layout_row = if compact {
            probe(format!("assembly-layout-{}", self.key))
                .flex()
                .flex_col()
                .child(stage)
                .child(inspector)
        } else {
            probe(format!("assembly-layout-{}", self.key))
                .flex()
                .when(expanded, |row| row.flex_1().min_h(px(stage_height)))
                .child(stage.flex_1())
                .child(inspector)
        };

        let selected_part = selected
            .as_deref()
            .and_then(|id| assembly.index(id).map(|index| &assembly.parts[index]));
        let mut info_copy = div().flex().flex_col().flex_1().min_w_0().gap_1();
        if let Some(part) = selected_part {
            let related: Vec<String> = assembly
                .related(&part.id)
                .iter()
                .map(|p| p.name.clone())
                .collect();
            info_copy = info_copy.child(
                probe(format!("part-detail-{}", self.key))
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        probe(format!("part-detail-{}-{}", self.key, part.id))
                            .text_size(px(15.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(safe_text(&part.name)),
                    )
                    .when(!part.summary.is_empty(), |d| {
                        d.child(
                            div()
                                .text_size(px(14.))
                                .text_color(rgb(p.secondary_ink))
                                .child(safe_text(&part.summary)),
                        )
                    })
                    .when(!related.is_empty(), |d| {
                        d.child(mono(
                            &format!("Connected: {}", related.join(", ")),
                            p.secondary_ink,
                        ))
                    }),
            );
        } else {
            info_copy = info_copy.child(
                div()
                    .text_size(px(14.))
                    .text_color(rgb(p.secondary_ink))
                    .child("Illustrative reconstruction from the answer's description, not measured geometry. Select a part to see what it does."),
            );
        }
        if let Some(bar) = self.hidden_parts_bar(&built, &inspection) {
            info_copy = info_copy.child(bar);
        }
        if !built.missing.is_empty() {
            info_copy = info_copy.child(mono(
                &format!(
                    "Geometry unavailable for {}; listed below without a shape. {}",
                    built.missing.join(", "),
                    built.reasons.join(" ")
                ),
                p.warning_ink,
            ));
        }
        let mut info_actions = div().flex().flex_wrap().items_center().gap_1().flex_none();
        if let Some(part) = selected_part {
            let (store_iso, key_iso, built_iso) =
                (self.store.clone(), self.key.clone(), built.clone());
            let (store_hide, key_hide, id_hide) =
                (self.store.clone(), self.key.clone(), part.id.clone());
            let (store_ask, key_ask, block_ask, id_ask) = (
                self.store.clone(),
                self.key.clone(),
                self.block.clone(),
                part.id.clone(),
            );
            info_actions = info_actions
                .child(button(
                    self.id("isolate"),
                    "Isolate",
                    format!("Isolate: {}", safe_text(&spec.title)),
                    Some(inspection.isolated),
                    p,
                    move |cx| {
                        inspect(&store_iso, &key_iso, &built_iso, |i, _, _| {
                            i.isolated = !i.isolated
                        });
                        cx.refresh_windows();
                    },
                ))
                .child(button(
                    self.id("hide"),
                    "Hide",
                    format!("Hide: {}", safe_text(&spec.title)),
                    None,
                    p,
                    move |cx| {
                        store_hide.hide_part(&key_hide, &id_hide);
                        cx.refresh_windows();
                    },
                ))
                .child(button(
                    format!("ask-part-{}", self.key),
                    "Ask about this",
                    format!("Ask about {}", safe_text(&part.name)),
                    None,
                    p,
                    move |cx| {
                        store_ask.ask_part(&key_ask, &block_ask, &id_ask);
                        if store_ask.expanded(&key_ask) {
                            store_ask.toggle_expanded(&key_ask);
                        }
                        cx.refresh_windows();
                    },
                ));
        }
        let part_info = probe(format!("part-info-{}", self.key))
            .flex()
            .when(compact, |d| d.flex_col().items_start().gap_2())
            .when(!compact, |d| d.items_center().justify_between().gap_3())
            .px(px(18.))
            .py(px(15.))
            .border_t_1()
            .border_color(rgb(p.divider))
            .child(info_copy)
            .when(selected_part.is_some(), |d| d.child(info_actions));

        let saved = self.store.saved(&self.key);
        let note = self.store.notice(&self.key);
        let variants = (!saved.is_empty() || note.is_some()).then(|| {
            let chips = saved.iter().map(|entry| {
                let number = entry.number;
                let text = self
                    .store
                    .saved_scene_label(&self.key, number)
                    .unwrap_or_else(|| entry.label.clone());
                let (store, key) = (self.store.clone(), self.key.clone());
                let active = viewing == Some(number);
                action_button_with_context(
                    format!("view-saved-{}-{number}", self.key),
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .child(assembly_icon(
                            AssemblyIcon::Bookmark,
                            14.,
                            if active {
                                p.accent_graphic
                            } else {
                                p.secondary_ink
                            },
                        ))
                        .child(mono(
                            &safe_text(&text),
                            if active {
                                p.accent_graphic
                            } else {
                                p.secondary_ink
                            },
                        )),
                    format!("View saved scenario {number}"),
                    Some(active),
                    Rc::new(move |cx| {
                        store.view_saved(&key, (!active).then_some(number));
                        cx.refresh_windows();
                    }),
                )
                .flex()
                .items_center()
                .px(px(9.))
                .py(px(5.))
                .rounded(px(8.))
                .border_1()
                .border_color(if active {
                    gpui::Hsla::from(rgb(p.accent_graphic))
                } else {
                    gpui::transparent_black()
                })
                .when(active, |d| d.bg(shell::alpha(p.accent_graphic, 0.09)))
                .hover(move |style| style.bg(rgb(p.hover)))
                .focus_visible(move |style| style.border_color(rgb(p.focus)).shadow(shell::glow(p)))
            });
            let preview_bar = viewing.and_then(|number| {
                let entry = saved.iter().find(|entry| entry.number == number)?;
                let (store_restore, key_restore) = (self.store.clone(), self.key.clone());
                let (store_fork, key_fork) = (self.store.clone(), self.key.clone());
                let (store_live, key_live) = (self.store.clone(), self.key.clone());
                let differences = self.store.compare(&self.key, number);
                Some(
                    probe(format!("saved-{}-{number}", self.key))
                        .flex()
                        .flex_col()
                        .gap_1()
                        .px(px(10.))
                        .py(px(8.))
                        .rounded(px(8.))
                        .bg(rgb(p.current))
                        .child(
                            div()
                                .flex()
                                .flex_wrap()
                                .items_center()
                                .gap_2()
                                .child(mono(
                                    &format!(
                                        "{} · r{} · {}",
                                        entry.label, entry.revision, entry.summary
                                    ),
                                    p.ink,
                                ))
                                .child(button(
                                    format!("restore-saved-{}-{number}", self.key),
                                    "Restore",
                                    format!(
                                        "Restore saved scenario {number} as a new revision and keep the original"
                                    ),
                                    None,
                                    p,
                                    move |cx| {
                                        store_restore.restore(&key_restore, number);
                                        cx.refresh_windows();
                                    },
                                ))
                                .child(button(
                                    format!("fork-saved-{}-{number}", self.key),
                                    "Fork",
                                    format!("Fork a new branch from saved scenario {number}"),
                                    None,
                                    p,
                                    move |cx| {
                                        store_fork.fork(&key_fork, number);
                                        cx.refresh_windows();
                                    },
                                ))
                                .child(button(
                                    format!("return-live-{}-{number}", self.key),
                                    "Return to live",
                                    "Return from saved snapshot to live values".into(),
                                    None,
                                    p,
                                    move |cx| {
                                        store_live.view_saved(&key_live, None);
                                        cx.refresh_windows();
                                    },
                                )),
                        )
                        .children(differences.into_iter().map(|change| {
                            probe(format!("compare-{}-{number}-{}", self.key, change.label)).child(
                                mono(
                                    &format!(
                                        "{} · {} → {}",
                                        change.label, change.saved, change.live
                                    ),
                                    p.secondary_ink,
                                ),
                            )
                        })),
                )
            });
            probe(format!("assembly-variants-{}", self.key))
                .flex()
                .flex_col()
                .gap_2()
                .px(px(15.))
                .pb(px(10.))
                .child(div().flex().flex_wrap().items_center().gap_1().children(chips))
                .children(preview_bar)
                .children(note.map(|text| {
                    probe(format!("save-note-{}", self.key)).child(mono(&text, p.warning_ink))
                }))
        });

        let settle = {
            let store = self.store.clone();
            Rc::new(move |cx: &mut App| {
                let store = store.clone();
                cx.defer(move |_| store.flush());
            })
        };
        let (inside, outside, typed) = (settle.clone(), settle.clone(), settle);
        let model_live = built.missing.is_empty();
        let label = format!(
            "Model {}: {} · r{revision}",
            kind_word(spec.kind).to_lowercase(),
            safe_text(&spec.title)
        );
        probe(format!("intelligent-{}", self.key))
            .capture_any_mouse_up(move |_, _, cx| inside(cx))
            .on_mouse_up_out(gpui::MouseButton::Left, move |_, _, cx| outside(cx))
            .capture_key_up(move |_, _, cx| typed(cx))
            .role(Role::Group)
            .aria_label(if model_live {
                format!("{label}. {}", safe_text(&spec.fallback))
            } else {
                label
            })
            .flex()
            .flex_col()
            .w_full()
            .min_w_0()
            .when(!expanded, |card| card.overflow_hidden())
            .when(expanded, |card| card.h_full().overflow_y_scroll())
            .text_color(rgb(p.ink))
            .bg(rgb(p.sheet))
            .rounded(px(if compact { 16. } else { 20. }))
            .shadow(shell::paper_shadow(p))
            .border_1()
            .border_color(rgb(if viewing.is_some() {
                p.warning_graphic
            } else {
                p.divider
            }))
            .child(header.flex_none())
            .when(!model_live, |d| {
                d.child(
                    div()
                        .px_3()
                        .pt_2()
                        .text_color(rgb(p.secondary_ink))
                        .child(safe_text(&spec.fallback)),
                )
            })
            .child(layout_row.when(expanded && compact, |row| row.flex_none()))
            .children(self.interrupted_banner().map(|banner| banner.flex_none()))
            .child(part_info.flex_none())
            .children(variants)
            .children(self.asks().map(|asks| asks.px(px(15.)).pb(px(12.))))
    }

    fn input(
        &self,
        input: &Input,
        values: &State,
        evaluation: &Evaluation,
        rollout: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> Stateful<Div> {
        let p = self.palette;
        let spec = &self.block.spec;
        let shown = eval::display(spec, values, evaluation, &input.id).unwrap_or_default();
        let mapped = mapped_display(spec, values, evaluation, &input.id);
        let inline = rollout && mapped.is_none();
        let shown = mapped.unwrap_or(shown);
        let fault = self
            .store
            .fault(&self.key)
            .filter(|(id, _)| *id == input.id)
            .map(|(_, message)| message);
        let checks: Vec<String> = eval::checks(spec, values, evaluation)
            .into_iter()
            .filter(|check| check.input == input.id && !check.passed)
            .map(|check| check.message)
            .collect();
        let caption = |value: Div| {
            div()
                .flex()
                .items_center()
                .gap_2()
                .min_w_0()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_color(rgb(p.secondary_ink))
                        .child(safe_text(&input.label)),
                )
                .child(probe(format!("value-{}-{}={shown}", self.key, input.id)).child(value))
        };
        let mut row = probe(format!("input-{}-{}", self.key, input.id))
            .flex()
            .gap_1()
            .when(!inline, |row| {
                row.flex_col().child(caption(
                    mono(&shown, p.ink).font_weight(FontWeight::SEMIBOLD),
                ))
            });
        match &input.control {
            Control::Slider {
                min,
                max,
                step,
                unit,
                ..
            } => {
                let (min, max, step) = (*min, *max, *step);
                let current = number(values.get(&input.id)).unwrap_or(min);
                let set = {
                    let (store, key, id, spec) = (
                        self.store.clone(),
                        self.key.clone(),
                        input.id.clone(),
                        spec.clone(),
                    );
                    move |value: f64| store.set_direct(&key, &spec, &id, Value::Number(value))
                };
                let nudge = {
                    let set = set.clone();
                    move |delta: Step| {
                        let next = match delta {
                            Step::Down => current - step,
                            Step::Up => current + step,
                            Step::PageDown => current - step * 10.,
                            Step::PageUp => current + step * 10.,
                            Step::Start => min,
                            Step::End => max,
                        };
                        set(next)
                    }
                };
                let drag = set.clone();
                let (minus, plus) = (nudge.clone(), nudge.clone());
                let slider = div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(button(
                        format!("less-{}-{}", self.key, input.id),
                        "−",
                        format!("Decrease {}", safe_text(&input.label)),
                        None,
                        p,
                        move |cx| {
                            minus(Step::Down);
                            cx.refresh_windows();
                        },
                    ))
                    .child(div().flex_1().min_w_0().child(track(
                        Track {
                            id: format!("slider-{}-{}", self.key, input.id),
                            label: safe_text(&input.label),
                            value_text: shown.clone(),
                            value: current,
                            range: (min, max, step),
                            fraction: if max > min {
                                ((current - min) / (max - min)) as f32
                            } else {
                                0.
                            },
                            stops: vec![],
                            disabled: false,
                            set: Rc::new(move |fraction, _, _| {
                                drag(min + (max - min) * f64::from(fraction))
                            }),
                            nudge: Rc::new(move |delta, _, _| nudge(delta)),
                        },
                        p,
                        window,
                        cx,
                    )))
                    .child(button(
                        format!("more-{}-{}", self.key, input.id),
                        "+",
                        format!("Increase {}", safe_text(&input.label)),
                        None,
                        p,
                        move |cx| {
                            plus(Step::Up);
                            cx.refresh_windows();
                        },
                    ))
                    .child(
                        mono(
                            &format!(
                                "{} – {}",
                                eval::format(min, eval::step_decimals(step)),
                                eval::format(max, eval::step_decimals(step))
                            ),
                            p.tertiary_ink,
                        )
                        .flex_none(),
                    );
                let entry = self.entry(
                    input,
                    eval::format(current, eval::step_decimals(step)).replace(',', ""),
                    unit.as_deref().unwrap_or_default(),
                    inline,
                    window,
                    cx,
                );
                row = if inline {
                    let half = |side: Div| side.flex_1().flex_basis(px(260.)).min_w_0();
                    row.flex_wrap()
                        .items_center()
                        .gap(px(9.))
                        .child(half(caption(entry)))
                        .child(half(slider))
                } else {
                    row.child(slider).child(entry)
                };
            }
            Control::Scenario { scenarios, .. } => {
                let names: Vec<String> = scenarios
                    .iter()
                    .map(|id| {
                        spec.scenarios
                            .iter()
                            .find(|s| &s.id == id)
                            .map_or(id.clone(), |s| s.label.clone())
                    })
                    .collect();
                let last = (names.len().max(2) - 1) as f64;
                let current = number(values.get(&input.id)).unwrap_or(0.);
                let mut position =
                    crate::atelier::scenario_position(spec, values, &input.id, scenarios);
                if position == "Manual settings" {
                    position.push_str(" · move to follow the presets");
                }
                let set = {
                    let (store, key, id, spec) = (
                        self.store.clone(),
                        self.key.clone(),
                        input.id.clone(),
                        spec.clone(),
                    );
                    move |value: f64| {
                        store.set(
                            &key,
                            &spec,
                            &id,
                            Value::Number((value * 100.).round() / 100.),
                        )
                    }
                };
                let drag = set.clone();
                row = row
                    .child(track(
                        Track {
                            id: format!("slider-{}-{}", self.key, input.id),
                            label: format!("{} scenario", safe_text(&input.label)),
                            value_text: position.clone(),
                            value: current,
                            range: (0., last, 0.01),
                            fraction: (current / last) as f32,
                            stops: (0..names.len()).map(|i| i as f32 / last as f32).collect(),
                            disabled: false,
                            set: Rc::new(move |fraction, _, _| drag(f64::from(fraction) * last)),
                            nudge: Rc::new(move |step, _, _| {
                                set(match step {
                                    Step::Down | Step::PageDown => (current.ceil() - 1.).max(0.),
                                    Step::Up | Step::PageUp => (current.floor() + 1.).min(last),
                                    Step::Start => 0.,
                                    Step::End => last,
                                })
                            }),
                        },
                        p,
                        window,
                        cx,
                    ))
                    .child(div().flex().justify_between().gap_2().children(
                        names.iter().enumerate().map(|(index, name)| {
                            button(
                                format!("preset-{}-{}-{index}", self.key, input.id),
                                &safe_text(name),
                                format!("Use the {} preset", safe_text(name)),
                                Some(position == format!("{name} preset")),
                                p,
                                self.change(&input.id, Value::Number(index as f64)),
                            )
                        }),
                    ))
                    .child(
                        probe(format!("scenario-{}-{}={position}", self.key, input.id))
                            .child(mono(&position, p.secondary_ink)),
                    );
            }
            Control::Toggle { .. } => {
                let on = matches!(values.get(&input.id), Some(Value::Bool(true)));
                row = row.child(button(
                    format!("toggle-{}-{}", self.key, input.id),
                    if on { "On" } else { "Off" },
                    safe_text(&input.label),
                    Some(on),
                    p,
                    self.change(&input.id, Value::Bool(!on)),
                ));
            }
            Control::Segmented { options, .. } => {
                let current = number(values.get(&input.id));
                row = row.child(
                    probe(format!("options-{}-{}", self.key, input.id))
                        .flex()
                        .flex_wrap()
                        .gap_1()
                        .role(Role::RadioGroup)
                        .aria_label(safe_text(&input.label))
                        .children(options.iter().map(|option| {
                            button(
                                format!("option-{}-{}-{}", self.key, input.id, option.value),
                                &safe_text(&option.label),
                                format!("{} {}", safe_text(&input.label), safe_text(&option.label)),
                                Some(current == Some(option.value)),
                                p,
                                self.change(&input.id, Value::Number(option.value)),
                            )
                            .when(current == Some(option.value), |d| d.bg(rgb(p.current)))
                        })),
                );
            }
        }
        for message in fault.into_iter().chain(checks) {
            row = row.child(mono(&message, p.warning_ink));
        }
        row
    }

    fn values(
        &self,
        items: &[String],
        values: &State,
        evaluation: &Evaluation,
        baseline: Option<(&State, &Evaluation)>,
        built: Option<&Rc<Built>>,
        dial_size: f32,
    ) -> Div {
        let p = self.palette;
        let spec = &self.block.spec;
        let dial = built.and_then(|built| {
            let part = items.iter().find_map(|id| {
                spec.bindings.iter().find_map(|binding| {
                    (binding.property == Property::Label && &binding.node == id)
                        .then_some(&binding.part)
                })
            })?;
            built.assembly.dial(part)?;
            Some((built.clone(), part.clone()))
        });
        let label = |id: &str| {
            spec.nodes
                .iter()
                .find(|node| node.id == id)
                .map(|node| node.label.clone())
                .or_else(|| {
                    spec.inputs
                        .iter()
                        .find(|input| input.id == id)
                        .map(|input| input.label.clone())
                })
                .unwrap_or_else(|| id.to_owned())
        };
        let numeric = |state: &State, evaluation: &Evaluation, id: &str| match evaluation.get(id) {
            Some(Ok(Value::Number(value))) => Some(*value),
            Some(_) => None,
            None => number(state.get(id)),
        };
        let rows = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .gap_1()
            .children(items.iter().map(|id| {
                let shown = eval::display(spec, values, evaluation, id)
                    .unwrap_or_else(|| "unavailable".into());
                let change = baseline.and_then(|(state, base)| {
                    let difference = eval::difference(
                        numeric(values, evaluation, id)?,
                        numeric(state, base, id)?,
                    );
                    let decimals = spec
                        .nodes
                        .iter()
                        .find(|node| &node.id == id)
                        .map_or(2, |node| node.round);
                    Some(
                        if difference.absolute.abs() < 10f64.powi(-i32::from(decimals)) / 2. {
                            "matches baseline".to_owned()
                        } else {
                            let sign = if difference.absolute > 0. { "+" } else { "−" };
                            let relative = difference
                                .relative
                                .map(|r| format!(" ({sign}{} %)", eval::format(r.abs() * 100., 1)))
                                .unwrap_or_default();
                            format!(
                                "{sign}{} vs baseline{relative}",
                                eval::format(difference.absolute.abs(), decimals)
                            )
                        },
                    )
                });
                probe(format!("readout-{}-{id}={shown}", self.key))
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_color(rgb(p.secondary_ink))
                            .child(safe_text(&label(id))),
                    )
                    .child(
                        mono(&shown, p.ink)
                            .text_size(px(14.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_right()
                            .min_w(px(96.)),
                    )
                    .when_some(change, |d, change| {
                        d.child(mono(&change, p.secondary_ink).min_w(px(150.)))
                    })
            }));
        div()
            .flex()
            .items_start()
            .gap_3()
            .when_some(dial, |d, (built, part)| {
                d.child(probe(format!("value-dial-{}", self.key)).flex_none().child(
                    super::viewport::dial(
                        self.store.clone(),
                        self.key.clone(),
                        built,
                        part,
                        p,
                        dial_size,
                    ),
                ))
            })
            .child(rows)
    }

    fn chart(
        &self,
        view: &View,
        values: &State,
        baseline: Option<&State>,
        viewing: bool,
    ) -> Option<Div> {
        let p = self.palette;
        let spec = &self.block.spec;
        let ViewBody::Chart { x, series, .. } = &view.body else {
            return None;
        };
        let live = Rc::new(eval::chart(spec, &view.id, values)?);
        let base = Rc::new(baseline.and_then(|state| eval::chart(spec, &view.id, state)));
        let painted = (live.clone(), base.clone());
        let input = spec.inputs.iter().find(|input| &input.id == x)?;
        let unit = match &input.control {
            Control::Slider { unit, .. } => unit.clone().unwrap_or_default(),
            _ => String::new(),
        };
        let at = number(values.get(x)).unwrap_or(0.);
        let all: Vec<f64> = live
            .series
            .iter()
            .chain(base.as_ref().iter().flat_map(|b| b.series.iter()))
            .flatten()
            .flatten()
            .copied()
            .collect();
        let (low, high) = all
            .iter()
            .fold((f64::MAX, f64::MIN), |(lo, hi), v| (lo.min(*v), hi.max(*v)));
        if all.is_empty() {
            return Some(div().child(mono("No values to plot for these inputs.", p.warning_ink)));
        }
        let pad = ((high - low) * 0.08).max(0.5);
        let (low, high) = (low - pad, high + pad);
        let x_range = (
            live.x.first().copied().unwrap_or(0.),
            live.x.last().copied().unwrap_or(1.),
        );
        let names: Vec<String> = series
            .iter()
            .map(|s| {
                s.label
                    .clone()
                    .or_else(|| {
                        spec.nodes
                            .iter()
                            .find(|n| n.id == s.node)
                            .map(|n| n.label.clone())
                    })
                    .unwrap_or_else(|| s.node.clone())
            })
            .collect();
        let table = self.store.table(&self.key);
        let (store, key, id, spec_for_scrub) = (
            self.store.clone(),
            self.key.clone(),
            x.clone(),
            spec.clone(),
        );
        let plot = canvas(
            |bounds, window, _| window.insert_hitbox(bounds, gpui::HitboxBehavior::Normal),
            move |bounds: Bounds<gpui::Pixels>, hitbox: gpui::Hitbox, window, _| {
                let (live, base) = painted;
                let left = bounds.origin.x + px(8.);
                let width = bounds.size.width - px(16.);
                let top = bounds.origin.y + px(8.);
                let height = bounds.size.height - px(16.);
                let place = |xv: f64, yv: f64| {
                    point(
                        left + width
                            * (((xv - x_range.0) / (x_range.1 - x_range.0).max(1e-9)) as f32),
                        top + height * (1. - ((yv - low) / (high - low)) as f32),
                    )
                };
                window.paint_quad(gpui::fill(
                    Bounds::new(point(left, top + height), size(width, px(1.))),
                    rgb(p.divider),
                ));
                let draw =
                    |line: &[Option<f64>], color: u32, thickness: f32, window: &mut Window| {
                        let mut path = gpui::PathBuilder::stroke(px(thickness));
                        let mut open = false;
                        for (xv, yv) in live.x.iter().zip(line) {
                            match yv {
                                Some(yv) if open => path.line_to(place(*xv, *yv)),
                                Some(yv) => {
                                    path.move_to(place(*xv, *yv));
                                    open = true;
                                }
                                None => open = false,
                            }
                        }
                        if let Ok(path) = path.build() {
                            window.paint_path(path, rgb(color));
                        }
                    };
                if let Some(base) = base.as_ref() {
                    for line in &base.series {
                        draw(line, p.tertiary_ink, 1.5, window);
                    }
                }
                for line in &live.series {
                    draw(line, p.accent_graphic, 2., window);
                }
                let marker = place(at, low);
                window.paint_quad(gpui::fill(
                    Bounds::new(point(marker.x, top), size(px(1.), height)),
                    rgb(p.secondary_ink),
                ));
                if !viewing {
                    window.set_cursor_style(gpui::CursorStyle::ResizeLeftRight, &hitbox);
                    let scrub = (
                        store.clone(),
                        key.clone(),
                        id.clone(),
                        spec_for_scrub.clone(),
                        hitbox.clone(),
                    );
                    let value_at = move |position: gpui::Point<gpui::Pixels>| {
                        x_range.0
                            + (x_range.1 - x_range.0)
                                * f64::from(((position.x - left) / width).clamp(0., 1.))
                    };
                    window.on_mouse_event(move |event: &gpui::MouseDownEvent, phase, window, _| {
                        let (store, key, id, spec, hitbox) = &scrub;
                        if phase == gpui::DispatchPhase::Bubble && hitbox.is_hovered(window) {
                            store.set_direct(
                                key,
                                spec,
                                id,
                                Value::Number(value_at(event.position)),
                            );
                            window.refresh();
                        }
                    });
                    let drag = (
                        store.clone(),
                        key.clone(),
                        id.clone(),
                        spec_for_scrub.clone(),
                        hitbox,
                    );
                    window.on_mouse_event(move |event: &gpui::MouseMoveEvent, phase, window, _| {
                        let (store, key, id, spec, hitbox) = &drag;
                        if phase == gpui::DispatchPhase::Bubble
                            && event.pressed_button == Some(gpui::MouseButton::Left)
                            && hitbox.is_hovered(window)
                        {
                            store.set_direct(
                                key,
                                spec,
                                id,
                                Value::Number(value_at(event.position)),
                            );
                            window.refresh();
                        }
                    });
                }
            },
        )
        .w_full()
        .h(px(160.));
        let sample = |values: &[Option<f64>]| -> String {
            let index = live
                .x
                .iter()
                .position(|v| *v >= at)
                .unwrap_or(live.x.len().saturating_sub(1));
            values
                .get(index)
                .copied()
                .flatten()
                .map_or("gap".into(), |v| eval::format(v, 1))
        };
        let summary = names
            .iter()
            .zip(&live.series)
            .map(|(name, line)| {
                format!("{name} {} at {} {unit}", sample(line), eval::format(at, 0))
            })
            .collect::<Vec<_>>()
            .join(" · ");
        let (store, key) = (self.store.clone(), self.key.clone());
        let mut body = probe(format!("chart-{}-{}", self.key, view.id))
            .flex()
            .flex_col()
            .gap_1()
            .role(Role::Figure)
            .aria_label(format!(
                "{}. {summary}",
                view.title.clone().unwrap_or_default()
            ))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(safe_text(view.title.as_deref().unwrap_or("Chart"))),
                    )
                    .when(base.as_ref().is_some(), |d| {
                        d.child(mono("— live   ┄ baseline", p.secondary_ink))
                    })
                    .child(button(
                        format!("table-{}-{}", self.key, view.id),
                        if table { "Chart" } else { "Table" },
                        "Switch between chart and table".into(),
                        Some(table),
                        p,
                        move |cx| {
                            store.toggle_table(&key);
                            cx.refresh_windows();
                        },
                    )),
            );
        body = if table {
            let stride = (live.x.len() / 12).max(1);
            body.child(
                div().flex().flex_col().children(
                    live.x
                        .iter()
                        .enumerate()
                        .filter(|(i, _)| i % stride == 0 || *i + 1 == live.x.len())
                        .map(|(i, xv)| {
                            let cells = live
                                .series
                                .iter()
                                .map(|line| line[i].map_or("gap".into(), |v| eval::format(v, 1)))
                                .collect::<Vec<_>>()
                                .join("   ");
                            mono(
                                &format!("{:>8} {unit}   {cells}", eval::format(*xv, 0)),
                                p.ink,
                            )
                        }),
                ),
            )
        } else {
            body.child(
                div()
                    .relative()
                    .rounded(px(6.))
                    .bg(rgb(p.recess))
                    .child(plot),
            )
            .child(
                div()
                    .flex()
                    .justify_between()
                    .child(mono(
                        &format!("{} {unit}", eval::format(x_range.0, 0)),
                        p.tertiary_ink,
                    ))
                    .child(mono(
                        &format!(
                            "{} – {}",
                            eval::format(low + pad, 1),
                            eval::format(high - pad, 1)
                        ),
                        p.tertiary_ink,
                    ))
                    .child(mono(
                        &format!("{} {unit}", eval::format(x_range.1, 0)),
                        p.tertiary_ink,
                    )),
            )
        };
        Some(
            div().child(
                body.child(
                    probe(format!("chart-summary-{}-{}", self.key, view.id))
                        .child(mono(&summary, p.secondary_ink)),
                ),
            ),
        )
    }

    fn blur(
        &self,
        view: &View,
        label: &str,
        blur: &eval::Blur,
        window: &mut Window,
        cx: &mut App,
    ) -> Div {
        let p = self.palette;
        let level = super::blur::level(blur.level);
        let reading = level.map_or_else(
            || "unavailable".to_owned(),
            |level| format!("{} %", super::blur::percent(level)),
        );
        let focus = window
            .use_keyed_state(
                format!("blur-focus-{}-{}", self.key, view.id),
                cx,
                |_, cx| cx.focus_handle().tab_stop(true),
            )
            .read(cx)
            .clone();
        probe(format!("blur-{}-{}={reading}", self.key, view.id))
            .track_focus(&focus)
            .role(Role::Group)
            .aria_label(safe_text(&blur.alt))
            .focus(move |style| style.border_color(rgb(p.focus)))
            .border_1()
            .border_color(rgb(p.divider))
            .rounded(px(8.))
            .p_2()
            .flex()
            .flex_col()
            .gap_1()
            .child(mono(&format!("{label} · {reading}"), p.secondary_ink))
            .children(level.map(|level| super::blur::sample(level, p)))
            .into_div()
    }

    fn footer(&self, viewing: Option<usize>, rollout: bool) -> Div {
        let p = self.palette;
        let saved = self.store.saved(&self.key);
        let pinned = self.store.has_baseline(&self.key);
        let act = |name: &str, text: &str, pressed: Option<bool>, run: fn(&Store, &str, &Spec)| {
            let (store, key, spec) = (
                self.store.clone(),
                self.key.clone(),
                self.block.spec.clone(),
            );
            button(
                self.id(name),
                text,
                format!("{text}: {}", safe_text(&self.block.spec.title)),
                pressed,
                p,
                move |cx| {
                    run(&store, &key, &spec);
                    cx.refresh_windows();
                },
            )
        };
        let mut row = div().flex().flex_wrap().items_center().gap_1();
        if viewing.is_none() {
            let ask = {
                let (store, key, block) =
                    (self.store.clone(), self.key.clone(), self.block.clone());
                button(
                    self.id("ask"),
                    "Ask about this",
                    format!(
                        "Ask about this scenario: {}",
                        safe_text(&self.block.spec.title)
                    ),
                    None,
                    p,
                    move |cx| {
                        store.ask_scenario(&key, &block);
                        cx.refresh_windows();
                    },
                )
            };
            if rollout {
                let secondary = vec![
                    act("baseline", "Pin baseline", Some(pinned), |s, k, _| s.pin(k))
                        .into_any_element(),
                    act("undo", "Undo", None, |s, k, _| s.undo(k)).into_any_element(),
                    ask.into_any_element(),
                ];
                row = row.child(
                    div()
                        .w_full()
                        .flex()
                        .items_start()
                        .justify_between()
                        .gap_2()
                        .child(mono("Simulation only", p.secondary_ink))
                        .child(
                            div()
                                .flex()
                                .items_start()
                                .gap_1()
                                .child(RolloutMore {
                                    id: self.id("rollout-more"),
                                    content: secondary,
                                    palette: p,
                                })
                                .child(act("save", "Save scenario", None, |s, k, _| s.save(k))),
                        ),
                );
            } else {
                row = row
                    .child(act("baseline", "Pin baseline", Some(pinned), |s, k, _| {
                        s.pin(k)
                    }))
                    .child(act("save", "Save scenario", None, |s, k, _| s.save(k)))
                    .child(act("undo", "Undo", None, |s, k, _| s.undo(k)))
                    .child(act("reset", "Reset", None, |s, k, spec| s.reset(k, spec)))
                    .child(ask);
            }
        }
        let saves = saved.into_iter().map(|saved| {
            let number = saved.number;
            let act = |name: &str, text: &str, help: String, run: fn(&Store, &str, usize), toggles: bool| {
                let (store, key) = (self.store.clone(), self.key.clone());
                button(
                    format!("{name}-saved-{}-{number}", self.key),
                    text,
                    help,
                    toggles.then_some(viewing == Some(number)),
                    p,
                    move |cx| {
                        run(&store, &key, number);
                        cx.refresh_windows();
                    },
                )
            };
            let differences = (viewing == Some(number)).then(|| {
                self.store
                    .compare(&self.key, number)
                    .into_iter()
                    .map(|change| {
                        probe(format!("compare-{}-{number}-{}", self.key, change.label)).child(mono(
                            &format!("{} · {} → {}", change.label, change.saved, change.live),
                            p.secondary_ink,
                        ))
                    })
                    .collect::<Vec<_>>()
            });
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    probe(format!("saved-{}-{number}", self.key))
                        .flex()
                        .items_center()
                        .gap_1()
                        .px_2()
                        .rounded(px(6.))
                        .bg(rgb(if viewing == Some(number) {
                            p.current
                        } else {
                            p.recess
                        }))
                        .child(mono(
                            &format!("{} · r{} · {}", saved.label, saved.revision, saved.summary),
                            p.ink,
                        ))
                        .child(act(
                            "view",
                            "View",
                            format!("View saved scenario {number}"),
                            |s, k, n| s.view_saved(k, (s.viewing(k) != Some(n)).then_some(n)),
                            true,
                        ))
                        .child(act(
                            "restore",
                            "Restore",
                            format!("Restore saved scenario {number} as a new revision and keep the original"),
                            Store::restore,
                            false,
                        ))
                        .child(act(
                            "fork",
                            "Fork",
                            format!("Fork a new branch from saved scenario {number}"),
                            Store::fork,
                            false,
                        )),
                )
                .children(differences.into_iter().flatten())
        });
        let note = self
            .store
            .notice(&self.key)
            .map(|text| probe(format!("save-note-{}", self.key)).child(mono(&text, p.warning_ink)));
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(row)
            .children(note)
            .children(saves)
            .children(self.asks())
    }

    fn asks(&self) -> Option<Stateful<Div>> {
        let p = self.palette;
        let bound = self.store.binding(&self.key).is_some();
        let asks: Vec<Ask> = self
            .store
            .asks()
            .into_iter()
            .filter(|ask| {
                ask.block == self.key
                    && (!bound
                        || crate::view::answer_target_matches(
                            self.block.revision,
                            &self.block.spec,
                            ask.revision,
                            ask.part.as_deref(),
                        ))
            })
            .collect();
        if asks.is_empty() {
            return None;
        }
        let preview = asks
            .iter()
            .map(|ask| ask.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        let chips = asks
            .into_iter()
            .map(|ask| ask_chip(&self.store, ask, p, None));
        let store = self.store.clone();
        Some(
            probe(format!("ask-preview-{}", self.key))
                .role(Role::Group)
                .aria_label("Context for your next message")
                .flex()
                .flex_col()
                .gap_1()
                .p_2()
                .rounded(px(6.))
                .border_1()
                .border_color(rgb(p.divider))
                .child(mono(
                    "Context for your next message · nothing is sent until you send it",
                    p.secondary_ink,
                ))
                .child(div().flex().flex_wrap().gap_1().children(chips))
                .child(probe(format!("ask-text-{}", self.key)).child(mono(&preview, p.ink)))
                .child(button(
                    format!("ask-clear-{}", self.key),
                    "Clear context",
                    "Clear the context for your next message".into(),
                    None,
                    p,
                    move |cx| {
                        store.clear_asks();
                        cx.refresh_windows();
                    },
                )),
        )
    }

    fn draw(&self, viewer: Option<&Viewer>, window: &mut Window, cx: &mut App) -> AnyElement {
        let p = self.palette;
        let spec = &self.block.spec;
        let revision = self.block.revision;
        self.store.prepare(&self.key, spec, revision);
        let viewing = self.store.viewing(&self.key);
        let (values, baseline) = self.store.values(&self.key);
        let evaluation = eval::evaluate(spec, &values);
        let base = baseline
            .as_ref()
            .map(|state| (state, eval::evaluate(spec, state)));
        let (shown, moving) = self.store.present(
            &self.key,
            &values,
            super::motion::now_ms(),
            crate::gpui_view::frame_motion(),
        );
        if moving {
            window.request_animation_frame();
        }
        let built = spec.scene.as_ref().and_then(|_| {
            self.store.built(&self.key, revision, &shown, || {
                scene::build(
                    spec,
                    &shown,
                    &eval::evaluate(spec, &shown),
                    [
                        (p.accent_graphic >> 16) as u8,
                        (p.accent_graphic >> 8) as u8,
                        p.accent_graphic as u8,
                    ],
                    &self.store.meshes(),
                )
            })
        });
        let window_size = window.viewport_size();
        let window_width = f32::from(window_size.width);
        let expanded = self.store.expanded(&self.key);
        let width = if expanded && viewer.is_some() {
            f32::from(Viewer::width(window)) - 2.
        } else {
            window_width.min(crate::gpui_view::focus_width(window_width)) - 100.
        };
        let window_height = f32::from(window_size.height);
        if super::state::is_assembly_spec(spec)
            && let Some(viewer) = viewer
            && let Some(built) = built
        {
            return self
                .assembly_card(
                    built,
                    viewing,
                    revision,
                    width,
                    window_height,
                    expanded,
                    viewer,
                    window,
                    cx,
                )
                .into_any_element();
        }
        let dial_size = super::viewport::dial_size(width, window_width, window_height);
        let frame = layout::frame(width, spec.layout, expanded).at_height(window_height);
        let wide = frame.split;
        let mut primary = div().flex().flex_col().gap_3().min_w_0();
        let mut secondary = div().flex().flex_col().gap_3().min_w_0();
        if let (Some(built), Some(viewer)) = (built.clone(), viewer) {
            primary = primary.child(self.scene(
                built,
                layout::stage_height(window_height, wide, expanded),
                viewer,
                window,
                cx,
            ));
        }
        let rollout = super::rollout::panel_for_spec(&self.key, spec, &values, p, window, cx);
        let is_rollout = rollout.is_some();
        let rollout_card = is_rollout && spec.scene.is_none() && spec.inputs.len() == 2;
        secondary = secondary.children(rollout);
        if !spec.inputs.is_empty() {
            let inputs = spec
                .inputs
                .iter()
                .map(|input| self.input(input, &values, &evaluation, rollout_card, window, cx))
                .collect::<Vec<_>>();
            secondary = secondary.child(
                probe(format!("controls-{}", self.key))
                    .flex()
                    .flex_col()
                    .gap_3()
                    .children(inputs),
            );
        }
        for view in &spec.views {
            let element = match &view.body {
                ViewBody::Scene { .. } => None,
                ViewBody::Values { items } => Some(self.values(
                    items,
                    &values,
                    &evaluation,
                    base.as_ref().map(|(s, e)| (*s, e)),
                    built.as_ref(),
                    dial_size,
                )),
                ViewBody::Text { template } => Some(
                    probe(format!("story-{}-{}", self.key, view.id))
                        .child(div().text_size(px(14.)).child(safe_text(&eval::text(
                            spec,
                            template,
                            &values,
                            &evaluation,
                        ))))
                        .into_div(),
                ),
                ViewBody::Chart { .. } => self.chart(view, &values, baseline.as_ref(), false),
                ViewBody::Table { columns, rows } => Some(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(mono(&columns.join(" │ "), p.secondary_ink))
                        .children(rows.iter().map(|row| mono(&row.join(" │ "), p.ink))),
                ),
                ViewBody::Diagram { nodes, edges } => {
                    Some(self.diagram(nodes, edges, built.as_deref()))
                }
                ViewBody::Blur { label, .. } => eval::blur(spec, &evaluation, &view.id)
                    .map(|blur| self.blur(view, label, &blur, window, cx)),
                ViewBody::Steps { steps } => Some(div().flex().flex_col().gap_1().children(
                    steps.iter().enumerate().map(|(i, step)| {
                        div()
                            .flex()
                            .flex_col()
                            .child(div().font_weight(FontWeight::SEMIBOLD).child(format!(
                                "{}. {}",
                                i + 1,
                                safe_text(&step.title)
                            )))
                            .child(
                                div()
                                    .text_color(rgb(p.secondary_ink))
                                    .child(safe_text(&step.text)),
                            )
                    }),
                )),
            };
            if let Some(element) = element {
                secondary = secondary.child(element);
            }
        }
        let body = if wide && built.is_some() {
            div()
                .flex()
                .gap_4()
                .child(primary.flex_1())
                .child(secondary.w(px(layout::CONTROLS)).flex_none())
        } else {
            div()
                .flex()
                .flex_col()
                .gap_3()
                .child(primary)
                .child(secondary)
        };
        let settle = {
            let store = self.store.clone();
            Rc::new(move |cx: &mut App| {
                let store = store.clone();
                cx.defer(move |_| store.flush());
            })
        };
        let (inside, outside, typed) = (settle.clone(), settle.clone(), settle);
        let model_live = built.as_ref().is_some_and(|built| built.missing.is_empty());
        let label = format!(
            "Model {}: {}",
            kind_word(spec.kind).to_lowercase(),
            safe_text(&spec.title)
        );
        probe(format!("intelligent-{}", self.key))
            .capture_any_mouse_up(move |_, _, cx| inside(cx))
            .on_mouse_up_out(gpui::MouseButton::Left, move |_, _, cx| outside(cx))
            .capture_key_up(move |_, _, cx| typed(cx))
            .role(Role::Group)
            .aria_label(if model_live {
                format!("{label}. {}", safe_text(&spec.fallback))
            } else {
                label
            })
            .flex()
            .flex_col()
            .w_full()
            .min_w_0()
            .text_color(rgb(p.ink))
            .bg(rgb(p.sheet))
            .when(rollout_card, |card| {
                card.relative()
                    .max_w(px(828.))
                    .mx_auto()
                    .child(self.focus_stage_reveal_canvas())
            })
            .rounded(px(if is_rollout { 19. } else { frame.radius }))
            .shadow(shell::paper_shadow(p))
            .border_1()
            .border_color(rgb(if viewing.is_some() {
                p.warning_graphic
            } else {
                p.divider
            }))
            .child(self.header(viewing, revision, frame, is_rollout, viewer))
            .children(self.interrupted_banner())
            .when(!model_live, |d| {
                d.child(
                    div()
                        .px_3()
                        .pt_2()
                        .text_color(rgb(p.secondary_ink))
                        .child(safe_text(&spec.fallback)),
                )
            })
            .child(
                body.px_3()
                    .when(rollout_card, |body| body.px(px(23.)))
                    .pt(px(if window_height <= layout::COMPACT_WINDOW {
                        6.
                    } else {
                        12.
                    }))
                    .pb_3(),
            )
            .when(!spec.inputs.is_empty() || spec.scene.is_some(), |d| {
                d.child(self.footer(viewing, is_rollout).px_3().pb_3())
            })
            .into_any_element()
    }

    fn diagram(
        &self,
        nodes: &[ycoding_client::atelier::spec::DiagramNode],
        edges: &[ycoding_client::atelier::spec::Edge],
        built: Option<&Built>,
    ) -> Div {
        let p = self.palette;
        let selected = self.store.inspection(&self.key).selected;
        let label = |id: &str| {
            nodes
                .iter()
                .find(|n| n.id == id)
                .map_or(id.to_owned(), |n| n.label.clone())
        };
        div()
            .flex()
            .flex_col()
            .gap_1()
            .children(nodes.iter().map(|node| {
                let linked = node.part.is_some() && node.part == selected;
                let (store, key) = (self.store.clone(), self.key.clone());
                let part = node.part.clone();
                let built_rc = built.map(|_| ());
                let outgoing: Vec<String> = edges
                    .iter()
                    .filter(|e| e.from == node.id)
                    .map(|e| {
                        format!(
                            "→ {}{}",
                            label(&e.to),
                            e.label
                                .as_ref()
                                .map(|l| format!(" ({l})"))
                                .unwrap_or_default()
                        )
                    })
                    .collect();
                button(
                    format!("node-{}-{}", self.key, node.id),
                    &safe_text(&node.label),
                    format!("Select {}", safe_text(&node.label)),
                    Some(linked),
                    p,
                    move |cx| {
                        if built_rc.is_some() {
                            store.select(&key, part.clone());
                            cx.refresh_windows();
                        }
                    },
                )
                .when(linked, |d| d.bg(rgb(p.current)))
                .child(mono(&outgoing.join("  "), p.secondary_ink))
            }))
    }
}

trait IntoDiv {
    fn into_div(self) -> Div;
}

impl IntoDiv for Stateful<Div> {
    fn into_div(self) -> Div {
        div().child(self)
    }
}

#[cfg(test)]
mod tests {
    use ycoding_client::atelier::{Block, compile};

    use super::BlockView;
    use crate::gpui_view::intelligent::Store;

    struct BlockTestView {
        store: Store,
        key: String,
        block: Block,
    }

    impl gpui::Render for BlockTestView {
        fn render(
            &mut self,
            _window: &mut gpui::Window,
            _cx: &mut gpui::Context<Self>,
        ) -> impl gpui::IntoElement {
            BlockView {
                store: self.store.clone(),
                key: self.key.clone(),
                block: self.block.clone(),
                palette: crate::presentation::shell_palette("dark", true),
                stale: false,
            }
        }
    }

    const BIKE: &str = include_str!("../../../../schema/tests/fixtures/ui-v2/bicycle.md");

    #[gpui::test]
    fn interrupted_update_renders_warning_banner_and_retry_without_hiding_assembly(
        cx: &mut gpui::TestAppContext,
    ) {
        use gpui::{px, size};
        const KEY: &str = "msg_45-bike";
        let block = compile(PURE_BIKE).block("bike").unwrap().clone();
        let store = Store::default();
        let observed = store.clone();
        let (view, window) = cx.add_window_view(move |_, _| BlockTestView {
            store,
            key: KEY.into(),
            block,
        });
        window.simulate_resize(size(px(1363.), px(1600.)));
        window.run_until_parked();
        let click = |cx: &mut gpui::VisualTestContext, id: &'static str| {
            let target = cx.debug_bounds(id).unwrap().center();
            cx.simulate_click(target, Default::default());
            cx.run_until_parked();
        };
        click(window, "toggle-visibility-msg_45-bike-saddle");
        click(window, "part-msg_45-bike-frame");
        click(window, "isolate-msg_45-bike");
        click(window, "zoom-in-msg_45-bike");
        click(window, "ask-part-msg_45-bike");
        let before = observed.inspection(KEY);
        assert!(before.camera.is_some() && before.isolated && before.hidden.contains("saddle"));
        let original = observed.asks()[0].text.clone();
        let replace = |cx: &mut gpui::VisualTestContext, record: &str| {
            let source = format!("{PURE_BIKE}\n```ycoding-ui\n{record}\n```");
            let block = compile(&source).block("bike").unwrap().clone();
            view.update(cx, |view, cx| {
                view.block = block;
                cx.notify();
            });
            cx.run_until_parked();
        };
        replace(
            window,
            r#"{"v":2,"op":"patch","id":"bike","base":9,"remove":["frame"]}"#,
        );
        assert_eq!(observed.inspection(KEY), before);
        assert_eq!(observed.asks()[0].text, original);
        assert!(observed.asks()[0].stale.is_none());

        assert!(
            window
                .debug_bounds("interrupted-update-msg_45-bike")
                .is_some(),
            "interrupted update warning banner must render"
        );
        assert!(
            window.debug_bounds("retry-update-msg_45-bike").is_some(),
            "interrupted update retry button must render"
        );
        assert!(
            window.debug_bounds("parts-msg_45-bike").is_some(),
            "last valid assembly parts must remain visible"
        );
        replace(
            window,
            r#"{"v":2,"op":"patch","id":"bike","base":1,"remove":["frame","saddle"]}"#,
        );
        assert!(
            window
                .debug_bounds("interrupted-update-msg_45-bike")
                .is_none()
        );
        assert!(window.debug_bounds("part-msg_45-bike-frame").is_none());
        let after = observed.inspection(KEY);
        assert_eq!(after.camera, before.camera);
        assert_eq!(after.selected, None);
        assert!(!after.isolated && after.hidden.is_empty());
        assert_eq!(observed.asks()[0].text, original);
        assert!(window.debug_bounds("ask-stale-msg_45-bike/part").is_some());
        click(window, "part-msg_45-bike-fork");
        click(window, "ask-part-msg_45-bike");
        assert_eq!(observed.asks().len(), 1);
        assert_eq!(observed.asks()[0].part.as_deref(), Some("fork"));
        assert!(observed.asks()[0].stale.is_none());
    }

    const ROLLOUT: &str = concat!(
        "```ycoding-ui\n",
        r#"{"v":2,"op":"create","id":"beta-rollout","kind":"simulator","title":"Beta invitations","fallback":"Invite 7–8 people per day to reach 50 in 7 days.","inputs":[{"id":"people","type":"slider","label":"People","min":10,"max":500,"step":10,"default":50},{"id":"days","type":"slider","label":"Days","min":1,"max":14,"step":1,"default":7}],"nodes":[{"id":"per-day","label":"Per day","round":1,"expr":{"op":"div","args":[{"ref":"people"},{"ref":"days"}]}}],"views":[{"id":"out","type":"values","items":["per-day"]}]}"#,
        "\n```",
    );

    const PLAN: &str = "msg_19-plan";
    struct RolloutFocus(Store, Block, gpui::ScrollHandle);
    impl gpui::Render for RolloutFocus {
        fn render(
            &mut self,
            window: &mut gpui::Window,
            cx: &mut gpui::Context<Self>,
        ) -> impl gpui::IntoElement {
            use gpui::{div, prelude::*, px};
            BlockView::set_focus_stage_reveal(
                window,
                cx,
                self.2.clone(),
                "session".into(),
                PLAN.into(),
                true,
            );
            div()
                .id("reading")
                .w(px(850.))
                .max_w_full()
                .h(px(630.))
                .overflow_y_scroll()
                .track_scroll(&self.2)
                .child(div().h(px(500.)))
                .child(BlockView {
                    store: self.0.clone(),
                    key: PLAN.into(),
                    block: self.1.clone(),
                    palette: crate::presentation::shell_palette("dark", true),
                    stale: false,
                })
                .child(div().h(px(210.)))
        }
    }

    #[gpui::test]
    fn a_saved_rollout_opens_with_reset_and_save_visible_without_overriding_later_scroll(
        cx: &mut gpui::TestAppContext,
    ) {
        use gpui::{ScrollHandle, px, size};
        let block = compile(ROLLOUT).block("beta-rollout").unwrap().clone();
        let store = Store::default();
        store.prepare(PLAN, &block.spec, block.revision);
        store.save(PLAN);
        let scroll = ScrollHandle::new();
        scroll.scroll_to_bottom();
        let reading = scroll.clone();
        let observed = store.clone();
        let (_, window) = cx.add_window_view(move |_, _| RolloutFocus(store, block, reading));
        window.simulate_resize(size(px(1363.), px(630.)));
        window.run_until_parked();
        let reset = window.debug_bounds("reset-msg_19-plan").unwrap();
        let save = window.debug_bounds("save-msg_19-plan").unwrap();
        assert!(
            reset.top() >= px(0.) && save.bottom() <= px(630.),
            "{reset:?} {save:?}"
        );
        let panel = window.debug_bounds("rollout-panel-msg_19-plan").unwrap();
        assert!((panel.size.width - px(780.)).abs() <= px(1.));
        let slider = window.debug_bounds("slider-msg_19-plan-days").unwrap();
        let exact = window.debug_bounds("entry-msg_19-plan-days").unwrap();
        assert!(
            exact.right() <= slider.left()
                && (exact.center().y - slider.center().y).abs() <= px(1.)
        );
        let more = window.debug_bounds("more-msg_19-plan-days").unwrap();
        window.simulate_click(more.center(), Default::default());
        window.run_until_parked();
        assert!(window.debug_bounds("rollout-day-msg_19-plan-8").is_some());
        observed.edit_entry(PLAN, "days", |draft| draft.push_str("99"));
        window.simulate_click(reset.center(), Default::default());
        window.run_until_parked();
        assert!(observed.entry(PLAN, "days").draft.is_none());
        assert!(window.debug_bounds("rollout-day-msg_19-plan-8").is_none());
        assert!(window.debug_bounds("rollout-day-msg_19-plan-7").is_some());
        assert!(window.debug_bounds("view-saved-msg_19-plan-1").is_some());
        scroll.scroll_to_bottom();
        window.update(|window, _| window.refresh());
        window.run_until_parked();
        assert_eq!(scroll.offset().y, -scroll.max_offset().y);
        window.simulate_resize(size(px(420.), px(630.)));
        window.run_until_parked();
        let slider = window.debug_bounds("slider-msg_19-plan-days").unwrap();
        let exact = window.debug_bounds("entry-msg_19-plan-days").unwrap();
        assert!(slider.top() >= exact.bottom() && slider.right() <= px(420.));
    }

    #[gpui::test]
    fn a_streaming_rollout_keeps_the_reading_position_when_it_settles(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::{
            gpui_view::{TranscriptUi, intelligent},
            ui,
        };
        let scroll = gpui::ScrollHandle::new();
        let interaction = TranscriptUi::new(scroll.clone());
        let block = compile(ROLLOUT).block("beta-rollout").unwrap().clone();
        let store = intelligent::store(&interaction);
        let observe = |streaming| {
            let mut state = ui::State::default();
            state.chat.selected_session = Some("session".into());
            state.chat.transcript = ui::Read::Ready(ui::AtRevision {
                revision: 1,
                value: vec![ui::Message {
                    id: "msg_19".into(),
                    created: 1,
                    streaming,
                    author: "Agent".into(),
                    text: ROLLOUT.into(),
                    from_user: false,
                    delivery: ui::DeliveryStatus::Sent,
                    parts: vec![],
                    rating: None,
                }],
            });
            intelligent::observe_runtime(&interaction, &state);
        };
        observe(true);
        scroll.scroll_to_bottom();
        let reading = scroll.clone();
        let (_, window) = cx.add_window_view(move |_, _| RolloutFocus(store, block, reading));
        window.simulate_resize(gpui::size(gpui::px(1363.), gpui::px(630.)));
        window.run_until_parked();
        assert!(scroll.max_offset().y > gpui::px(0.));
        assert_eq!(scroll.offset().y, -scroll.max_offset().y);
        observe(false);
        window.update(|window, _| window.refresh());
        window.run_until_parked();
        assert_eq!(scroll.offset().y, -scroll.max_offset().y);
    }

    #[gpui::test]
    fn rollout_block_distributes_remainder_in_full_width_bars_above_sliders(
        cx: &mut gpui::TestAppContext,
    ) {
        let block = compile(ROLLOUT).block("beta-rollout").unwrap().clone();
        let store = Store::default();
        let key = "msg_19-beta-rollout".to_owned();
        store.prepare(&key, &block.spec, block.revision);
        store.save(&key);
        store.set(
            &key,
            &block.spec,
            "days",
            ycoding_client::atelier::spec::Value::Number(8.),
        );
        let observed = store.clone();

        let (_, window) = cx.add_window_view(move |_, _| BlockTestView {
            store: store.clone(),
            key: key.clone(),
            block: block.clone(),
        });
        window.run_until_parked();

        let view = window
            .debug_bounds("view-saved-msg_19-beta-rollout-1")
            .unwrap();
        window.simulate_click(view.center(), Default::default());
        window.run_until_parked();
        assert_eq!(observed.viewing("msg_19-beta-rollout"), Some(1));
        let mut bounds = |name: &'static str| window.debug_bounds(name).expect(name);
        let panel = bounds("rollout-panel-msg_19-beta-rollout");
        let controls = bounds("controls-msg_19-beta-rollout");
        assert!(
            panel.bottom() <= controls.top(),
            "chart must precede sliders"
        );
        let first = bounds("rollout-day-msg_19-beta-rollout-1");
        let last = bounds("rollout-day-msg_19-beta-rollout-7");
        assert_eq!(first.size.height, gpui::px(138.));
        assert_eq!(first.left(), panel.left());
        assert!((last.right() - panel.right()).abs() <= gpui::px(1.));
        let first_fill = bounds("rollout-fill-msg_19-beta-rollout-1");
        let last_fill = bounds("rollout-fill-msg_19-beta-rollout-7");
        assert_eq!(first_fill.size.width, first.size.width);
        assert!((first_fill.size.height - last_fill.size.height * 0.16).abs() < gpui::px(1.));
        let view = bounds("view-saved-msg_19-beta-rollout-1");
        window.simulate_click(view.center(), Default::default());
        window.run_until_parked();
        assert_eq!(observed.viewing("msg_19-beta-rollout"), None);
        assert!(
            window
                .debug_bounds("save-msg_19-beta-rollout")
                .is_some_and(|save| save.size.height > gpui::px(0.))
        );
        assert!(
            window
                .debug_bounds("rollout-more-msg_19-beta-rollout")
                .unwrap()
                .right()
                <= window
                    .debug_bounds("save-msg_19-beta-rollout")
                    .unwrap()
                    .left(),
            "the other scenario actions sit behind More beside Save scenario"
        );
        assert!(
            window
                .debug_bounds("rollout-day-msg_19-beta-rollout-8")
                .is_some()
        );
    }

    #[gpui::test]
    fn no_input_assembly_renders_save_scenario_button(cx: &mut gpui::TestAppContext) {
        let tower_md = concat!(
            "```ycoding-ui\n",
            r#"{"v":2,"op":"create","id":"tower","kind":"assembly","title":"Tower","fallback":"Two-part tower.","inputs":[],"nodes":[],"scene":{"units":"mm","parts":[{"id":"base","label":"Base","shape":{"type":"box","size":[10,10,10]},"tone":"metal"},{"id":"cap","label":"Cap","shape":{"type":"box","size":[6,4,6]},"position":[0,7,0],"tone":"glass"}]},"views":[{"id":"model","type":"scene","selected":"base"}]}"#,
            "\n```",
        );
        let block = compile(tower_md).block("tower").unwrap().clone();
        assert!(block.spec.inputs.is_empty());
        let store = Store::default();
        let key = "msg_r07-tower".to_owned();
        store.prepare(&key, &block.spec, block.revision);

        let (_, window) = cx.add_window_view(move |_, _| BlockTestView {
            store: store.clone(),
            key: key.clone(),
            block: block.clone(),
        });
        window.run_until_parked();
        assert!(
            window.debug_bounds("save-msg_r07-tower").is_some(),
            "assembly with no inputs must expose Save scenario"
        );
    }

    #[gpui::test]
    fn hidden_parts_bar_renders_individual_restore_button_per_hidden_part(
        cx: &mut gpui::TestAppContext,
    ) {
        let block = compile(BIKE).block("bike").unwrap().clone();
        let store = Store::default();
        let key = "msg_18-bike".to_owned();
        store.prepare(&key, &block.spec, block.revision);

        let check_store = store.clone();
        let (_, window) = cx.add_window_view(move |_, _| BlockTestView {
            store: store.clone(),
            key: key.clone(),
            block: block.clone(),
        });
        window.run_until_parked();

        for part_id in [
            "part-msg_18-bike-front-wheel",
            "part-msg_18-bike-front-brake",
        ] {
            let part = window
                .debug_bounds(part_id)
                .unwrap_or_else(|| panic!("part button must render for {part_id}"));
            window.simulate_click(part.center(), Default::default());
            window.run_until_parked();

            let hide = window
                .debug_bounds("hide-msg_18-bike")
                .expect("Hide button must render when a part is selected");
            window.simulate_click(hide.center(), Default::default());
            window.run_until_parked();
        }

        let show_front_wheel = window
            .debug_bounds("show-part-msg_18-bike-front-wheel")
            .expect("individual Show button must render for hidden front-wheel");
        assert!(
            window
                .debug_bounds("show-part-msg_18-bike-front-brake")
                .is_some(),
            "individual Show button must render for hidden front-brake"
        );
        window.simulate_click(show_front_wheel.center(), Default::default());
        window.run_until_parked();

        let inspection = check_store.inspection("msg_18-bike");
        assert!(!inspection.hidden.contains("front-wheel"));
        assert!(inspection.hidden.contains("front-brake"));
    }

    const PURE_BIKE: &str = concat!(
        "```ycoding-ui\n",
        r#"{"v":2,"op":"create","id":"bike","kind":"assembly","title":"Bicycle assembly","fallback":"Eight-part bicycle assembly.","inputs":[],"nodes":[],"scene":{"units":"mm","parts":[{"id":"frame","label":"Frame","shape":{"type":"box","size":[100,40,10]},"position":[0,0,0],"explode":[0,0,0],"tone":"frame"},{"id":"fork","label":"Fork","shape":{"type":"box","size":[12,60,12]},"position":[50,0,0],"explode":[20,0,0],"tone":"metal"},{"id":"steering","label":"Steering","shape":{"type":"box","size":[20,10,50]},"position":[50,35,0],"explode":[20,25,0],"tone":"muted"},{"id":"saddle","label":"Saddle","shape":{"type":"box","size":[24,8,16]},"position":[-30,45,0],"explode":[-10,25,0],"tone":"rubber"},{"id":"front-wheel","label":"Front Wheel","shape":{"type":"box","size":[60,60,8]},"position":[80,-25,0],"explode":[50,-10,0],"tone":"rubber"},{"id":"rear-wheel","label":"Rear Wheel","shape":{"type":"box","size":[60,60,8]},"position":[-80,-25,0],"explode":[-50,-10,0],"tone":"rubber"},{"id":"brakes","label":"Brakes","shape":{"type":"box","size":[12,12,14]},"position":[65,5,0],"explode":[35,10,0],"tone":"accent"},{"id":"drivetrain","label":"Drivetrain","shape":{"type":"box","size":[40,16,12]},"position":[-15,-25,0],"explode":[0,-25,0],"tone":"metal"}]},"views":[{"id":"model","type":"scene"}]}"#,
        "\n```",
    );

    #[gpui::test]
    fn expanded_assembly_escapes_transcript_clip_and_returns_with_camera_and_selection(
        cx: &mut gpui::TestAppContext,
    ) {
        use gpui::{MouseButton, div, point, prelude::*, px, size};
        const KEY: &str = "msg_18-overlay";
        struct Answer(Store, Block);
        impl gpui::Render for Answer {
            fn render(
                &mut self,
                _: &mut gpui::Window,
                _: &mut gpui::Context<Self>,
            ) -> impl gpui::IntoElement {
                div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .pt(px(116.))
                    .child(
                        div()
                            .id("reading")
                            .w(px(660.))
                            .max_w_full()
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .child(BlockView {
                                store: self.0.clone(),
                                key: KEY.into(),
                                block: self.1.clone(),
                                palette: crate::presentation::shell_palette("dark", true),
                                stale: false,
                            })
                            .child(div().debug_selector(|| "after-answer".into()).h(px(18.))),
                    )
                    .child(
                        div()
                            .debug_selector(|| "composer".into())
                            .h(px(180.))
                            .flex_none()
                            .occlude(),
                    )
            }
        }
        let block = compile(PURE_BIKE).block("bike").unwrap().clone();
        let store = Store::default();
        let observed = store.clone();
        let (_, window) = cx.add_window_view(move |_, _| Answer(store, block));
        window.simulate_resize(size(px(950.), px(816.)));
        window.run_until_parked();
        let bounds = |cx: &mut gpui::VisualTestContext, name: &'static str| {
            cx.debug_bounds(name)
                .unwrap_or_else(|| panic!("missing {name}"))
        };
        let click = |cx: &mut gpui::VisualTestContext, name| {
            let location = bounds(cx, name).center();
            cx.simulate_click(location, Default::default());
            cx.run_until_parked();
        };
        let inline = bounds(window, "scene-msg_18-overlay");
        let after = bounds(window, "after-answer");
        let composer = bounds(window, "composer");
        click(window, "expand-msg_18-overlay");
        let card = bounds(window, "intelligent-msg_18-overlay");
        assert!(
            (f32::from(card.size.width) - 912.).abs() <= 1.,
            "expanded card must leave the 660pt reading column: {card:?}"
        );
        assert!(card.top() >= px(15.) && card.top() <= px(17.) && card.bottom() <= px(801.));
        assert_eq!(bounds(window, "after-answer"), after);
        assert_eq!(bounds(window, "composer"), composer);
        let scene = bounds(window, "scene-msg_18-overlay");
        assert!(scene.bottom() > composer.top() && scene.bottom() <= card.bottom());
        window.simulate_keystrokes("4 right");
        assert!(
            window
                .debug_bounds("part-detail-msg_18-overlay-saddle")
                .is_some()
        );
        let before = observed
            .inspection(KEY)
            .camera
            .expect("arrow orbits immediately with reduced motion");
        let origin = point(scene.center().x, composer.top() + px(12.));
        let end = origin + point(px(45.), px(7.));
        window.simulate_mouse_down(origin, MouseButton::Left, Default::default());
        window.simulate_mouse_move(end, MouseButton::Left, Default::default());
        window.simulate_mouse_up(end, MouseButton::Left, Default::default());
        window.run_until_parked();
        let dragged = observed.inspection(KEY).camera.unwrap();
        assert_ne!(dragged.yaw, before.yaw);
        assert_ne!(dragged.pitch, before.pitch);
        window.simulate_keystrokes("] f");
        let fitted = observed.inspection(KEY);
        assert_eq!(fitted.selected.as_deref(), Some("front-wheel"));
        assert!(fitted.camera.unwrap().distance < dragged.distance);
        window.simulate_keystrokes("escape");
        assert_eq!(inline, bounds(window, "scene-msg_18-overlay"));
        assert_eq!(observed.inspection(KEY), fitted);
        window.simulate_keystrokes("enter");
        assert_eq!(
            bounds(window, "intelligent-msg_18-overlay").size.width,
            card.size.width,
            "Return restores the opener's focus"
        );
        click(window, "toggle-visibility-msg_18-overlay-saddle");
        click(window, "expand-msg_18-overlay");
        let returned = observed.inspection(KEY);
        assert!(returned.hidden.contains("saddle"));
        assert_eq!(returned.camera, fitted.camera);
        assert_eq!(returned.selected, fitted.selected);
    }

    #[gpui::test]
    fn expanded_assembly_tracks_window_and_keeps_inspector_reachable_across_breakpoints(
        cx: &mut gpui::TestAppContext,
    ) {
        use gpui::{px, size};
        let block = compile(PURE_BIKE).block("bike").unwrap().clone();
        let (_, window) = cx.add_window_view(move |_, _| BlockTestView {
            store: Store::default(),
            key: "msg_18-responsive".into(),
            block,
        });
        window.simulate_resize(size(px(1363.), px(936.)));
        window.run_until_parked();
        let open = window.debug_bounds("expand-msg_18-responsive").unwrap();
        window.simulate_click(open.center(), Default::default());
        for width in [
            1363.,
            811.,
            810.,
            809.,
            46.01 * 16.,
            46. * 16.,
            45.99 * 16.,
            640.,
            1650.,
        ] {
            window.simulate_resize(size(px(width), px(816.)));
            window.run_until_parked();
            let card = window
                .debug_bounds("intelligent-msg_18-responsive")
                .unwrap();
            let stage = window.debug_bounds("scene-msg_18-responsive").unwrap();
            let controls = window
                .debug_bounds("assembly-inspector-msg_18-responsive")
                .unwrap();
            let close = window.debug_bounds("expand-msg_18-responsive").unwrap();
            assert!(
                (f32::from(card.size.width) - (width * 0.96).min(1500.)).abs() <= 1.,
                "{width}: {card:?}"
            );
            assert!(
                card.contains(&close.center())
                    && card.contains(&stage.center())
                    && card.contains(&controls.center()),
                "{width}: {card:?} {controls:?}"
            );
            if width <= 640. {
                assert!(controls.top() >= stage.bottom() - px(1.));
                let frame = window.debug_bounds("part-msg_18-responsive-frame").unwrap();
                let fork = window.debug_bounds("part-msg_18-responsive-fork").unwrap();
                assert!(
                    fork.left() > frame.right() && fork.top() == frame.top(),
                    "compact part strip {frame:?} {fork:?}"
                );
                assert!((f32::from(stage.size.height) - 375.36).abs() <= 1.);
            } else {
                assert_eq!(controls.size.width, px(263.));
                assert!(controls.left() >= stage.right() - px(1.));
            }
        }
        window.simulate_keystrokes("escape");
        assert_eq!(
            window
                .debug_bounds("assembly-inspector-msg_18-responsive")
                .unwrap()
                .size
                .width,
            px(213.)
        );
    }

    #[gpui::test]
    fn expanded_assembly_picks_the_fitted_part_at_the_displayed_center_on_a_dense_display(
        cx: &mut gpui::TestAppContext,
    ) {
        let block = compile(PURE_BIKE).block("bike").unwrap().clone();
        let (_, window) = cx.add_window_view(move |_, _| BlockTestView {
            store: Store::default(),
            key: "msg_18-dense".into(),
            block,
        });
        window.simulate_resize(gpui::size(gpui::px(1363.), gpui::px(936.)));
        window.simulate_scale_factor_change(4.);
        window.run_until_parked();
        let button = window.debug_bounds("expand-msg_18-dense").unwrap();
        window.simulate_click(button.center(), Default::default());
        window.run_until_parked();
        window.simulate_keystrokes("4 f 1");
        assert!(
            window
                .debug_bounds("part-detail-msg_18-dense-frame")
                .is_some()
        );
        let scene = window.debug_bounds("scene-msg_18-dense").unwrap();
        window.simulate_click(scene.center(), Default::default());
        window.run_until_parked();
        assert!(
            window
                .debug_bounds("part-detail-msg_18-dense-saddle")
                .is_some()
        );
        let ask = window.debug_bounds("ask-part-msg_18-dense").unwrap();
        window.simulate_click(ask.center(), Default::default());
        window.run_until_parked();
        assert!(window.debug_bounds("viewer-dialog-msg_18-dense").is_none());
        assert!(window.debug_bounds("ask-preview-msg_18-dense").is_some());
    }

    #[gpui::test]
    fn pure_assembly_uses_v3_header_stage_inspector_part_info_and_variants(
        cx: &mut gpui::TestAppContext,
    ) {
        let block = compile(PURE_BIKE).block("bike").unwrap().clone();
        let store = Store::default();
        let key = "msg_18-pure-bike".to_owned();
        store.prepare(&key, &block.spec, block.revision);

        let check_store = store.clone();
        let (_, window) = cx.add_window_view(move |_, _| BlockTestView {
            store: store.clone(),
            key: key.clone(),
            block: block.clone(),
        });
        window.simulate_resize(gpui::size(gpui::px(1280.), gpui::px(1200.)));
        window.run_until_parked();

        let stage = window
            .debug_bounds("assembly-stage-msg_18-pure-bike")
            .expect("stage must render");
        let inspector = window
            .debug_bounds("assembly-inspector-msg_18-pure-bike")
            .expect("inspector must render");
        assert!(
            inspector.left() >= stage.right() - gpui::px(1.),
            "inspector sits beside stage on wide viewport"
        );
        assert!(
            window
                .debug_bounds("assembly-header-msg_18-pure-bike")
                .is_some()
        );
        assert!(window.debug_bounds("zoom-out-msg_18-pure-bike").is_some());
        assert!(window.debug_bounds("zoom-in-msg_18-pure-bike").is_some());
        assert!(window.debug_bounds("part-info-msg_18-pure-bike").is_some());
        assert!(window.debug_bounds("save-msg_18-pure-bike").is_some());
        assert_eq!(check_store.inspection("msg_18-pure-bike").explode, 0.);
        assert!(window.debug_bounds("reset-view-msg_18-pure-bike").is_some());
        assert!(window.debug_bounds("expand-msg_18-pure-bike").is_some());

        let eye = window
            .debug_bounds("toggle-visibility-msg_18-pure-bike-front-wheel")
            .expect("per-part visibility toggle must render");
        window.simulate_click(eye.center(), Default::default());
        window.run_until_parked();
        assert!(
            check_store
                .inspection("msg_18-pure-bike")
                .hidden
                .contains("front-wheel")
        );
        assert!(
            window
                .debug_bounds("show-part-msg_18-pure-bike-front-wheel")
                .is_some()
        );

        let part = window
            .debug_bounds("part-msg_18-pure-bike-saddle")
            .expect("saddle part row must render");
        window.simulate_click(part.center(), Default::default());
        window.run_until_parked();
        assert!(window.debug_bounds("ask-part-msg_18-pure-bike").is_some());

        let save = window
            .debug_bounds("save-msg_18-pure-bike")
            .expect("header save button must render");
        window.simulate_click(save.center(), Default::default());
        window.run_until_parked();
        assert!(
            window
                .debug_bounds("assembly-variants-msg_18-pure-bike")
                .is_some()
        );
        let chip = window
            .debug_bounds("view-saved-msg_18-pure-bike-1")
            .expect("saved view chip must render");
        window.simulate_click(chip.center(), Default::default());
        window.run_until_parked();
        assert_eq!(check_store.viewing("msg_18-pure-bike"), Some(1));
        assert!(
            window
                .debug_bounds("restore-saved-msg_18-pure-bike-1")
                .is_some()
        );
        assert!(
            window
                .debug_bounds("fork-saved-msg_18-pure-bike-1")
                .is_some()
        );
        let live = window
            .debug_bounds("return-live-msg_18-pure-bike-1")
            .expect("return to live action must render");
        window.simulate_click(live.center(), Default::default());
        window.run_until_parked();
        assert_eq!(check_store.viewing("msg_18-pure-bike"), None);
        let reset = window.debug_bounds("reset-view-msg_18-pure-bike").unwrap();
        window.simulate_click(reset.center(), Default::default());
        window.run_until_parked();
        let home = check_store.inspection("msg_18-pure-bike");
        assert!(home.hidden.is_empty() && home.selected.is_none() && !home.isolated);
        assert_eq!(home.explode, 0.);
        assert!(
            window
                .debug_bounds("view-saved-msg_18-pure-bike-1")
                .is_some()
        );
    }

    #[gpui::test]
    fn pure_assembly_stacks_inspector_below_stage_at_narrow_width(cx: &mut gpui::TestAppContext) {
        let block = compile(PURE_BIKE).block("bike").unwrap().clone();
        let store = Store::default();
        let key = "msg_18-narrow-bike".to_owned();
        store.prepare(&key, &block.spec, block.revision);

        let (_, window) = cx.add_window_view(move |_, _| BlockTestView {
            store: store.clone(),
            key: key.clone(),
            block: block.clone(),
        });
        window.simulate_resize(gpui::size(gpui::px(620.), gpui::px(900.)));
        window.run_until_parked();

        let stage = window
            .debug_bounds("assembly-stage-msg_18-narrow-bike")
            .expect("stage must render");
        let inspector = window
            .debug_bounds("assembly-inspector-msg_18-narrow-bike")
            .expect("inspector must render");
        assert!(
            inspector.top() >= stage.bottom() - gpui::px(1.),
            "inspector stacks below stage at narrow width"
        );
    }
}
