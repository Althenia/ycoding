use std::rc::Rc;

use gpui::{
    AnyElement, App, Bounds, Div, FontWeight, IntoElement, Role, Stateful, Window, canvas, div,
    point, prelude::*, px, rgb, size,
};
use ycoding_client::atelier::{
    Block, BlockState,
    eval::{self, Evaluation, State},
    spec::{Control, Input, Kind, Layout, Spec, Value, View, ViewBody},
};

use super::{
    Ask, Store,
    controls::{Step, Track, track},
    scene::{self, Built},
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

type Change = Rc<dyn Fn(&mut super::assembly::Inspection, &super::assembly::Assembly, f32)>;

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

fn number(value: Option<&Value>) -> Option<f64> {
    match value {
        Some(Value::Number(number)) => Some(*number),
        _ => None,
    }
}

impl RenderOnce for BlockView {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        self.draw(window, cx)
    }
}

impl BlockView {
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
        disabled: bool,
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
            .child(mono("Exact", p.tertiary_ink).flex_none())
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
                    .min_w(px(72.))
                    .px_2()
                    .py(px(2.))
                    .rounded(px(4.))
                    .border_1()
                    .border_color(rgb(if editing { p.focus } else { p.divider }))
                    .focus(move |style| style.border_color(rgb(p.focus)))
                    .bg(rgb(p.recess))
                    .on_mouse_down(gpui::MouseButton::Left, move |_, window, cx| {
                        if !disabled {
                            window.focus(&focus_on_click, cx);
                            cx.stop_propagation();
                        }
                    })
                    .on_key_down(move |event, _, cx| {
                        if disabled {
                            return;
                        }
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
                    .child(probe(format!("{id}={text}")).child(mono(&text, p.ink))),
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

    fn header(&self, live_view: Option<usize>, revision: u32) -> Div {
        let p = self.palette;
        let spec = &self.block.spec;
        let state = match &self.block.state {
            BlockState::Open => None,
            BlockState::Final => None,
            BlockState::Invalid(_) => Some(("Withdrawn", p.warning_ink)),
        };
        let mut header = div()
            .flex()
            .items_center()
            .flex_wrap()
            .gap_2()
            .child(mono(
                &format!(
                    "Generated by the assistant · illustrative · {} · r{revision}",
                    kind_word(spec.kind)
                ),
                p.secondary_ink,
            ))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(px(16.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(safe_text(&spec.title)),
            )
            .when_some(state, |d, (word, ink)| d.child(mono(word, ink)))
            .when(self.stale, |d| d.child(mono("Stale", p.warning_ink)));
        let expanded = self.store.expanded(&self.key);
        let verb = if expanded { "Collapse" } else { "Expand" };
        let (store, key) = (self.store.clone(), self.key.clone());
        header = header.child(button(
            self.id("expand"),
            verb,
            format!("{verb} {}", safe_text(&spec.title)),
            Some(expanded),
            p,
            move |cx| {
                store.toggle_expanded(&key);
                cx.refresh_windows();
            },
        ));
        if let Some(number) = live_view {
            let (store, key) = (self.store.clone(), self.key.clone());
            header = header
                .child(mono(
                    &format!("Viewing saved scenario {number}"),
                    p.warning_ink,
                ))
                .child(button(
                    self.id("live"),
                    "Return to live",
                    "Return to the live scenario".into(),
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

    fn scene(&self, built: Rc<Built>, height: f32, window: &mut Window, cx: &mut App) -> Div {
        let p = self.palette;
        let inspection = self.store.inspection(&self.key);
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
                Rc::new(|i, a, aspect| i.fit(a, aspect)),
            ))
            .child(act(
                "reset-view",
                "Reset view",
                None,
                Rc::new(|i, _, _| i.camera = None),
            ));
        if let Some(id) = selected.clone() {
            let hide = id.clone();
            tools = tools
                .child(act(
                    "isolate",
                    "Isolate",
                    Some(inspection.isolated),
                    Rc::new(|i, _, _| i.isolated = !i.isolated),
                ))
                .child(act(
                    "hide",
                    "Hide",
                    None,
                    Rc::new(move |i, _, _| i.hide(&hide)),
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
                Rc::new(|i, _, _| i.restore()),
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
                            i.explode = (fraction * 100.).round() / 100.
                        })
                    }),
                    nudge: Rc::new(move |step, _, _| {
                        inspect(&store2, &key2, &b2, |i, _, _| {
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
            .child(viewport(self, built.clone(), height, window, cx))
            .child(mono(
                &format!(
                    "Illustrative reconstruction from the answer · dimensions in {}",
                    built.units
                ),
                p.tertiary_ink,
            ))
            .child(tools)
            .child(separation);
        if !built.missing.is_empty() {
            column = column.child(mono(
                &format!(
                    "Geometry unavailable for {}; listed below without a shape.",
                    built.missing.join(", ")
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

    fn input(
        &self,
        input: &Input,
        values: &State,
        evaluation: &Evaluation,
        viewing: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> Stateful<Div> {
        let p = self.palette;
        let spec = &self.block.spec;
        let shown = eval::display(spec, values, evaluation, &input.id).unwrap_or_default();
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
        let mut row = probe(format!("input-{}-{}", self.key, input.id))
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_color(rgb(p.secondary_ink))
                            .child(safe_text(&input.label)),
                    )
                    .child(
                        probe(format!("value-{}-{}", self.key, input.id))
                            .child(mono(&shown, p.ink).font_weight(FontWeight::SEMIBOLD)),
                    ),
            );
        let disabled = viewing;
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
                    move |value: f64| store.set(&key, &spec, &id, Value::Number(value))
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
                row = row.child(
                    div()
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
                                if !disabled {
                                    minus(Step::Down);
                                    cx.refresh_windows();
                                }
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
                                disabled,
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
                                if !disabled {
                                    plus(Step::Up);
                                    cx.refresh_windows();
                                }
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
                        ),
                );
                row = row.child(self.entry(
                    input,
                    eval::format(current, eval::step_decimals(step)),
                    unit.as_deref().unwrap_or_default(),
                    disabled,
                    window,
                    cx,
                ));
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
                            disabled,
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
    ) -> Div {
        let p = self.palette;
        let spec = &self.block.spec;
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
        div()
            .flex()
            .flex_col()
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
            }))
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
                            store.set(key, spec, id, Value::Number(value_at(event.position)));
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
                            store.set(key, spec, id, Value::Number(value_at(event.position)));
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

    fn footer(&self, viewing: Option<usize>) -> Div {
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
            row = row
                .child(act("baseline", "Pin baseline", Some(pinned), |s, k, _| {
                    s.pin(k)
                }))
                .child(act("save", "Save scenario", None, |s, k, _| s.save(k)))
                .child(act("undo", "Undo", None, |s, k, _| s.undo(k)))
                .child(act("reset", "Reset", None, |s, k, spec| s.reset(k, spec)))
                .child({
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
                });
        }
        let saves = saved.into_iter().map(|(number, revision, summary)| {
            let (store, key) = (self.store.clone(), self.key.clone());
            let (store2, key2) = (self.store.clone(), self.key.clone());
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
                    &format!("Saved {number} · r{revision} · {summary}"),
                    p.ink,
                ))
                .child(button(
                    format!("view-saved-{}-{number}", self.key),
                    "View",
                    format!("View saved scenario {number}"),
                    Some(viewing == Some(number)),
                    p,
                    move |cx| {
                        store.view_saved(&key, Some(number));
                        cx.refresh_windows();
                    },
                ))
                .child(button(
                    format!("restore-saved-{}-{number}", self.key),
                    "Restore copy",
                    format!("Restore a working copy of saved scenario {number}"),
                    None,
                    p,
                    move |cx| {
                        store2.restore(&key2, number);
                        cx.refresh_windows();
                    },
                ))
        });
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(row)
            .children(saves)
            .children(self.asks())
    }

    fn asks(&self) -> Option<Stateful<Div>> {
        let p = self.palette;
        let asks: Vec<Ask> = self
            .store
            .asks()
            .into_iter()
            .filter(|ask| ask.block == self.key)
            .collect();
        if asks.is_empty() {
            return None;
        }
        let chips = asks.into_iter().map(|ask| {
            let (store, remove) = (self.store.clone(), ask.key.clone());
            probe(format!("ask-chip-{}", ask.key))
                .flex()
                .items_center()
                .gap_1()
                .px_2()
                .rounded(px(6.))
                .bg(rgb(p.recess))
                .child(mono(&safe_text(&ask.label), p.ink))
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
        });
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
                .child(
                    probe(format!("ask-text-{}", self.key))
                        .child(mono(&self.store.answer_context(), p.ink)),
                )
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

    fn draw(self, window: &mut Window, cx: &mut App) -> AnyElement {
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
        let built = spec.scene.as_ref().and_then(|_| {
            self.store.built(&self.key, revision, &values, || {
                scene::build(
                    spec,
                    &values,
                    &evaluation,
                    [
                        (p.accent_graphic >> 16) as u8,
                        (p.accent_graphic >> 8) as u8,
                        p.accent_graphic as u8,
                    ],
                )
            })
        });
        let width =
            f32::from(window.viewport_size().width).min(crate::gpui_view::FOCUS_WIDTH) - 100.;
        let expanded = self.store.expanded(&self.key);
        let wide =
            !expanded && width >= 760. && matches!(spec.layout, Layout::Wide | Layout::Split);
        let mut primary = div().flex().flex_col().gap_3().min_w_0();
        let mut secondary = div().flex().flex_col().gap_3().min_w_0();
        if let Some(built) = built.clone() {
            primary = primary.child(self.scene(
                built,
                if expanded {
                    560.
                } else if wide {
                    360.
                } else {
                    280.
                },
                window,
                cx,
            ));
        }
        if !spec.inputs.is_empty() {
            let inputs = spec
                .inputs
                .iter()
                .map(|input| self.input(input, &values, &evaluation, viewing.is_some(), window, cx))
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
                ViewBody::Chart { .. } => {
                    self.chart(view, &values, baseline.as_ref(), viewing.is_some())
                }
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
                .child(secondary.w(px(340.)).flex_none())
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
        probe(format!("intelligent-{}", self.key))
            .capture_any_mouse_up(move |_, _, cx| inside(cx))
            .on_mouse_up_out(gpui::MouseButton::Left, move |_, _, cx| outside(cx))
            .capture_key_up(move |_, _, cx| typed(cx))
            .role(Role::Group)
            .aria_label(format!(
                "Model {}: {}",
                kind_word(spec.kind).to_lowercase(),
                safe_text(&spec.title)
            ))
            .flex()
            .flex_col()
            .gap_3()
            .w_full()
            .min_w_0()
            .p_3()
            .text_color(rgb(p.ink))
            .bg(rgb(p.sheet))
            .rounded(px(8.))
            .shadow(shell::paper_shadow(p))
            .border_1()
            .border_color(rgb(if viewing.is_some() {
                p.warning_graphic
            } else {
                p.divider
            }))
            .child(self.header(viewing, revision))
            .child(
                div()
                    .text_color(rgb(p.secondary_ink))
                    .child(safe_text(&spec.fallback)),
            )
            .child(body)
            .when(!spec.inputs.is_empty(), |d| d.child(self.footer(viewing)))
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
