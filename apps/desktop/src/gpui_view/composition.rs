use std::{cell::RefCell, collections::HashMap, rc::Rc};

use gpui::{
    AnyElement, App, Div, FontWeight, IntoElement, RenderOnce, Role, ScrollHandle, Stateful,
    Window, div, prelude::*, px, relative, rgb,
};
use ycoding_client::atelier::{Component, calculate, composition};
use ycoding_client::atelier::{Segment, compile, spec::IssueCode};

use super::{
    SceneProbe, Scoper, Section, TranscriptDisclosure, action_button_with_context,
    intelligent::{BlockView, Store},
    scoped_markdown,
};
use crate::{
    gpui_host::shell,
    presentation::ShellPalette,
    reasoning_markdown::{self, Block},
    view::safe_text,
};

#[derive(Clone, Default)]
pub(super) struct Studio(Rc<RefCell<Views>>);

#[derive(Default)]
struct Views {
    blocks: Store,
    records: HashMap<String, Controls>,
    expanded: Option<String>,
    expanded_compares: HashMap<String, bool>,
    focus: Option<String>,
}

#[derive(Clone, Default)]
struct Controls {
    sort: Option<(usize, bool)>,
    selected: Option<usize>,
    plain: bool,
    after: bool,
    parameter: Option<i32>,
}

impl Studio {
    pub(crate) fn dismiss(&self) -> bool {
        let mut state = self.0.borrow_mut();
        let Some(key) = state.expanded.take() else {
            return false;
        };
        state.focus = Some(key);
        true
    }

    pub(crate) fn blocks(&self) -> Store {
        self.0.borrow().blocks.clone()
    }

    pub(crate) fn is_open(&self) -> bool {
        self.0.borrow().expanded.is_some()
    }

    pub(crate) fn clear(&self) {
        let blocks = self.blocks();
        *self.0.borrow_mut() = Views {
            blocks,
            ..Views::default()
        };
    }

    fn update(&self, key: &str, update: impl FnOnce(&mut Controls), cx: &mut App) {
        let mut state = self.0.borrow_mut();
        if state.records.len() >= 64
            && !state.records.contains_key(key)
            && let Some(old) = state
                .records
                .keys()
                .find(|k| state.expanded.as_ref() != Some(*k))
                .cloned()
        {
            state.records.remove(&old);
        }
        update(state.records.entry(key.into()).or_default());
        drop(state);
        cx.refresh_windows();
    }
}

#[derive(IntoElement)]
struct Sheet {
    key: String,
    item: Component,
    studio: Studio,
    palette: ShellPalette,
    expanded: bool,
    stale: bool,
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

fn notice(id: String, role: Role, text: &str, ink: u32) -> Stateful<Div> {
    probe(id)
        .role(role)
        .aria_label(safe_text(text))
        .child(mono(text, ink))
}

fn sanitize_issue_path(raw: &str) -> Option<&str> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > 80
        || trimmed.contains('{')
        || trimmed.contains('}')
        || !trimmed
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '$' | '.' | '[' | ']' | '-'))
    {
        return None;
    }
    Some(trimmed)
}

fn format_issue_detail(message: &str, path: &str) -> String {
    match sanitize_issue_path(path) {
        Some(clean) => format!("{message} ({clean})"),
        None => message.to_owned(),
    }
}

impl Studio {
    fn compare_expanded(&self, key: &str) -> bool {
        self.0
            .borrow()
            .expanded_compares
            .get(key)
            .copied()
            .unwrap_or(false)
    }

    fn toggle_compare_expanded(&self, key: &str, cx: &mut App) {
        let mut state = self.0.borrow_mut();
        let entry = state.expanded_compares.entry(key.to_owned()).or_default();
        *entry = !*entry;
        drop(state);
        cx.refresh_windows();
    }

    fn retained_comparison_card(
        &self,
        blocks: &Store,
        key: &str,
        live_revision: u32,
        palette: ShellPalette,
    ) -> Option<AnyElement> {
        let number = blocks.viewing(key)?;
        let row = blocks
            .saved(key)
            .into_iter()
            .find(|item| item.number == number)?;
        let changes = blocks.compare(key, number);
        let expanded = self.compare_expanded(key);
        let toggle_key = key.to_owned();
        let studio = self.clone();
        let return_store = blocks.clone();
        let return_key = key.to_owned();
        let header_text = if row.revision == live_revision {
            format!("{} vs Live · {} changes", row.label, changes.len())
        } else {
            format!(
                "{} (r{}) vs Live (r{}) · {} changes",
                row.label,
                row.revision,
                live_revision,
                changes.len()
            )
        };
        let mut card = probe(format!("retained-comparison-{key}"))
            .role(Role::Table)
            .aria_label(format!("Comparison of {} with live values", row.label))
            .flex()
            .flex_col()
            .gap_2()
            .p(px(if expanded { 14. } else { 10. }))
            .rounded(px(8.))
            .border_1()
            .border_color(rgb(palette.accent_graphic))
            .bg(rgb(if expanded {
                palette.current
            } else {
                palette.recess
            }))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(mono(&header_text, palette.ink))
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap_1()
                            .child(shell::text_action(
                                action_button_with_context(
                                    format!("expand-comparison-{key}"),
                                    if expanded {
                                        "Collapse comparison"
                                    } else {
                                        "Expand comparison"
                                    }
                                    .to_owned(),
                                    "Toggle expanded retained comparison".to_owned(),
                                    Some(expanded),
                                    Rc::new(move |cx| {
                                        studio.toggle_compare_expanded(&toggle_key, cx)
                                    }),
                                ),
                                palette,
                            ))
                            .child(shell::text_action(
                                action_button_with_context(
                                    format!("return-live-{key}"),
                                    "Return to live".to_owned(),
                                    "Return from saved snapshot to live values".to_owned(),
                                    None,
                                    Rc::new(move |cx| {
                                        return_store.view_saved(&return_key, None);
                                        cx.refresh_windows();
                                    }),
                                ),
                                palette,
                            )),
                    ),
            );
        if changes.is_empty() {
            card = card.child(mono("Matches live values.", palette.secondary_ink));
        } else {
            card = card.child(
                div()
                    .flex()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(mono("Reading", palette.secondary_ink)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(mono(&row.label, palette.secondary_ink)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(mono("Live", palette.secondary_ink)),
                    ),
            );
            for change in changes {
                card = card.child(
                    div()
                        .flex()
                        .gap_2()
                        .border_t_1()
                        .border_color(rgb(palette.divider))
                        .pt_1()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(mono(&change.label, palette.secondary_ink)),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(mono(&change.saved, palette.ink)),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(mono(&change.live, palette.ink)),
                        ),
                );
            }
        }
        Some(card.into_any_element())
    }
}

impl Sheet {
    fn button(
        &self,
        name: &str,
        text: &str,
        pressed: Option<bool>,
        change: impl Fn(&mut Controls) + 'static,
    ) -> Stateful<Div> {
        let key = self.key.clone();
        let studio = self.studio.clone();
        shell::text_action(
            action_button_with_context(
                format!("{name}-{}", self.item.id),
                text.to_owned(),
                format!("{text}: {}", safe_text(&self.item.title)),
                pressed,
                Rc::new(move |cx| studio.update(&key, &change, cx)),
            ),
            self.palette,
        )
    }

    fn calculation(&self, controls: &Controls) -> Div {
        let p = self.palette;
        let parameter = controls.parameter.unwrap_or(1);
        let result = calculate(&self.item, f64::from(parameter))
            .map_or_else(|| "Undefined".to_owned(), |value| value.to_string());
        let operation = match self.item.operation.as_deref() {
            Some("multiply") => "×",
            Some("divide") => "÷",
            Some("add") => "+",
            Some("subtract") => "−",
            _ => "",
        };
        let base = self
            .item
            .rows
            .first()
            .and_then(|row| row.last())
            .map_or("", String::as_str);
        div()
            .flex()
            .items_center()
            .flex_wrap()
            .gap_2()
            .bg(rgb(p.recess))
            .rounded(px(6.))
            .px_3()
            .py_1()
            .child(mono(&format!("{base}  {operation}"), p.secondary_ink))
            .child(
                self.button("decrease", "−", None, |s| {
                    s.parameter = Some(s.parameter.unwrap_or(1).saturating_sub(1))
                })
                .aria_label("Decrease parameter"),
            )
            .child(
                mono(&parameter.to_string(), p.ink)
                    .min_w(px(32.))
                    .text_center(),
            )
            .child(
                self.button("increase", "+", None, |s| {
                    s.parameter = Some(s.parameter.unwrap_or(1).saturating_add(1))
                })
                .aria_label("Increase parameter"),
            )
            .child(
                probe(format!("result-{}-{result}", self.item.id))
                    .min_w_0()
                    .text_size(px(18.))
                    .text_color(rgb(p.current_ink))
                    .child(format!("= {result}")),
            )
            .child(div().flex_1())
            .child(self.button("reset", "Reset", None, |s| s.parameter = None))
    }

    fn grid(&self, controls: &Controls, width: f32) -> Div {
        let p = self.palette;
        let item = &self.item;
        let chart = item.kind == "chart" && !controls.plain;
        let diagram = item.kind == "diagram" && !controls.plain;
        let stack = width < 152. * item.columns.len() as f32;
        let mut order = (0..item.rows.len()).collect::<Vec<_>>();
        if let Some((index, descending)) = controls.sort.filter(|(i, _)| *i < item.columns.len()) {
            order.sort_by(|a, b| {
                let (a, b) = (&item.rows[*a][index], &item.rows[*b][index]);
                let ord = if item.kind == "chart" && index == 1 {
                    a.parse::<f64>()
                        .ok()
                        .partial_cmp(&b.parse::<f64>().ok())
                        .unwrap_or(std::cmp::Ordering::Equal)
                } else {
                    a.cmp(b)
                };
                if descending { ord.reverse() } else { ord }
            });
        }
        let peak = item
            .rows
            .iter()
            .filter_map(|row| row.last()?.parse::<f64>().ok())
            .map(f64::abs)
            .fold(0., f64::max);
        let mut grid = div().w_full().flex().flex_col().gap_1();
        let header = div().flex().items_center().gap_2().flex_wrap().children(
            item.columns.iter().enumerate().map(|(i, column)| {
                let active = controls.sort.filter(|(index, _)| i == *index);
                let mark = active.map_or("", |(_, desc)| if desc { " ↓" } else { " ↑" });
                self.button(
                    &format!("sort-{i}"),
                    &format!("{}{mark}", safe_text(column)),
                    Some(active.is_some()),
                    move |s| {
                        s.sort = match s.sort {
                            Some((j, false)) if i == j => Some((i, true)),
                            Some((j, true)) if i == j => None,
                            _ => Some((i, false)),
                        };
                    },
                )
                .flex_1()
                .min_w_0()
                .aria_label(format!("Sort by {}", safe_text(column)))
            }),
        );
        grid = grid.child(header);
        let selected = controls.selected.and_then(|index| item.rows.get(index));
        for index in order {
            let row = &item.rows[index];
            let marked = controls.selected == Some(index);
            let linked =
                diagram && selected.is_some_and(|other| row[0] == other[1] || row[1] == other[0]);
            let mut cells = div()
                .w_full()
                .min_w_0()
                .flex()
                .gap_2()
                .when(stack, |d| d.flex_col());
            for (i, value) in row.iter().enumerate() {
                if diagram && i == 1 {
                    cells = cells.child(mono("→", p.current_ink));
                }
                let cell = div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .min_w_0()
                    .when(!stack, |d| d.flex_1())
                    .when(stack, |d| d.child(mono(&item.columns[i], p.secondary_ink)))
                    .child(mono(value, p.ink));
                let cell = if chart
                    && i == 1
                    && let Ok(v) = value.parse::<f64>()
                {
                    let share = if peak > 0. {
                        (v.abs() / peak) as f32
                    } else {
                        0.
                    };
                    cell.child(div().w_full().bg(rgb(p.divider)).h(px(4.)).child(
                        div().h_full().w(relative(share)).bg(rgb(if v < 0. {
                            p.warning_graphic
                        } else {
                            p.accent_graphic
                        })),
                    ))
                } else {
                    cell
                };
                cells = cells.child(cell);
            }
            let key = self.key.clone();
            let studio = self.studio.clone();
            let label = row
                .iter()
                .zip(&item.columns)
                .map(|(cell, column)| format!("{column}: {cell}"))
                .collect::<Vec<_>>()
                .join(", ");
            grid = grid.child(
                action_button_with_context(
                    format!("select-{}-{index}", item.id),
                    cells,
                    safe_text(&label),
                    Some(marked),
                    Rc::new(move |cx| {
                        studio.update(&key, |s| s.selected = (!marked).then_some(index), cx);
                    }),
                )
                .flex_none()
                .min_h(px(32.))
                .min_w_0()
                .px_2()
                .py_1()
                .border_l_2()
                .border_color(rgb(if marked || linked {
                    p.accent_graphic
                } else {
                    p.recess
                }))
                .bg(rgb(if marked { p.current } else { p.recess }))
                .hover(move |s| s.bg(rgb(p.hover)))
                .when(linked, |d| d.child(mono("Linked", p.current_ink))),
            );
        }
        grid
    }

    fn lines(&self, controls: &Controls) -> Div {
        let p = self.palette;
        let diff = self.item.kind == "diff";
        let mut body = div()
            .flex()
            .flex_col()
            .py_2()
            .min_w_0()
            .rounded(px(6.))
            .bg(rgb(p.recess));
        for (index, line) in self.item.text.split('\n').enumerate() {
            let (ink, background) = match line.as_bytes().first() {
                Some(b'+') if diff => (p.success_ink, p.success_tonal),
                Some(b'-') if diff && controls.after => continue,
                Some(b'-') if diff => (p.danger_ink, p.danger_tonal),
                _ => (p.ink, p.recess),
            };
            body = body.child(
                div()
                    .px_2()
                    .flex()
                    .min_h(px(18.))
                    .bg(rgb(background))
                    .gap_2()
                    .when(!controls.plain, |d| {
                        d.child(
                            mono(&(index + 1).to_string(), p.tertiary_ink)
                                .w(px(38.))
                                .flex_none()
                                .text_right(),
                        )
                    })
                    .child(mono(line, ink).flex_1()),
            );
        }
        body
    }
}

impl RenderOnce for Sheet {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let p = self.palette;
        let item = &self.item;
        let expanded = self.expanded;
        let key = self.key.clone();
        let studio = self.studio.clone();
        let controls = studio
            .0
            .borrow()
            .records
            .get(&key)
            .cloned()
            .unwrap_or_default();
        let scroll =
            window.use_keyed_state(format!("composition-scroll-{}", self.key), cx, |_, _| {
                ScrollHandle::new()
            });
        let focus = window
            .use_keyed_state(format!("focus-{}-{expanded}", self.key), cx, |_, cx| {
                cx.focus_handle().tab_stop(true)
            })
            .read(cx)
            .clone();
        let opener = if expanded {
            "Close workspace"
        } else {
            "Expand"
        };
        let expand = shell::text_action(
            action_button_with_context(
                format!("expand-{}", item.id),
                opener,
                format!("{opener}: {}", safe_text(&item.title)),
                Some(expanded),
                Rc::new(move |cx| {
                    let mut views = studio.0.borrow_mut();
                    views.expanded = (!expanded).then(|| key.clone());
                    views.focus = Some(key.clone());
                    drop(views);
                    cx.refresh_windows();
                }),
            ),
            p,
        )
        .aria_expanded(expanded)
        .track_focus(&focus);
        if self.studio.0.borrow().focus.as_ref() == Some(&self.key) {
            self.studio.0.borrow_mut().focus = None;
            window.focus(&focus, cx);
        }
        let origin = "MODEL";
        let mut header = div()
            .flex()
            .items_center()
            .gap_2()
            .flex_wrap()
            .flex_none()
            .child(mono(
                &format!("{origin} · {}", item.kind.to_uppercase()),
                p.secondary_ink,
            ))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(px(16.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(safe_text(&item.title)),
            )
            .when(self.stale, |d| d.child(mono("Stale", p.warning_ink)));
        if matches!(item.kind.as_str(), "chart" | "diagram") {
            header = header.child(self.button(
                "data",
                if controls.plain { "Visual" } else { "Table" },
                Some(controls.plain),
                |s| s.plain = !s.plain,
            ));
        }
        if item.columns.is_empty() {
            header = header.child(self.button(
                "numbers",
                "Line numbers",
                Some(!controls.plain),
                |s| s.plain = !s.plain,
            ));
        }
        if item.kind == "diff" {
            header = header.child(self.button(
                "after",
                "Hide deletions",
                Some(controls.after),
                |s| s.after = !s.after,
            ));
        }
        header = header.child(expand);
        let width = f32::from(window.viewport_size().width)
            .min(super::focus_width(f32::from(window.viewport_size().width)))
            - 100.;
        let mut body = div()
            .id(format!("cells-{}-{expanded}", self.key))
            .flex()
            .flex_col()
            .min_h_0()
            .gap_2()
            .overflow_y_scroll()
            .track_scroll(scroll.read(cx))
            .when(!expanded, |d| d.max_h(px(272.)))
            .when(expanded, |d| d.flex_1());
        if !item.columns.is_empty() {
            body = body.child(
                div()
                    .flex_none()
                    .text_color(rgb(p.secondary_ink))
                    .child(safe_text(&item.text)),
            );
            if item.operation.is_some() {
                body = body.child(self.calculation(&controls).flex_none());
            }
            body = body.child(self.grid(&controls, width).flex_none());
        } else {
            body = body.child(self.lines(&controls).flex_none());
        }
        let studio = self.studio.clone();
        probe(format!("model-ui-{}", item.id))
            .role(Role::Group)
            .aria_label(format!(
                "{origin} {}: {}",
                item.kind,
                safe_text(&item.title)
            ))
            .flex()
            .flex_col()
            .w_full()
            .min_w_0()
            .gap_2()
            .p_3()
            .min_h_0()
            .when(expanded, |d| {
                d.flex_1().on_key_down(move |event, _, cx| {
                    if event.keystroke.key == "escape" && studio.dismiss() {
                        cx.stop_propagation();
                        cx.refresh_windows();
                    }
                })
            })
            .text_color(rgb(p.ink))
            .bg(rgb(p.sheet))
            .rounded(px(8.))
            .shadow(shell::paper_shadow(p))
            .border_1()
            .border_color(rgb(p.divider))
            .child(header)
            .child(body)
    }
}

pub(super) struct Reply<'a> {
    pub session: &'a str,
    pub message: &'a str,
    pub index: usize,
    pub text: &'a str,
    pub stale: bool,
    pub running: bool,
    pub palette: ShellPalette,
    pub theme: &'static str,
    pub scoper: Scoper,
}

fn partial_note(running: bool) -> &'static str {
    if running {
        "Composing an interactive view…"
    } else {
        ycoding_client::wording::INTERRUPTED_VIEW
    }
}

impl Studio {
    pub(super) fn reply(
        &self,
        reply: Reply<'_>,
        workspace: &mut Option<AnyElement>,
    ) -> Option<AnyElement> {
        let text = reply.text;
        if !text.contains("```ycoding-ui") {
            return None;
        }
        let compiled = compile(text);
        let parsed = composition(text);
        if !compiled.blocks.is_empty()
            || parsed.components.is_empty()
                && compiled.segments.iter().any(|segment| match segment {
                    Segment::Pending => true,
                    Segment::Issue(index) => compiled
                        .issues
                        .get(*index)
                        .is_some_and(|issue| issue.block.is_some()),
                    _ => false,
                })
        {
            return Some(self.segments(&reply, compiled));
        }
        if parsed.components.is_empty() && parsed.issue.is_none() {
            return None;
        }
        let mut prose = text.to_owned();
        for block in reasoning_markdown::parse(text).into_iter().rev() {
            if let Block::Code { source, .. } = block
                && text[source.clone()].starts_with("```ycoding-ui")
            {
                prose.replace_range(source, "");
            }
        }
        let id = format!("native-{}-{}-{}", reply.session, reply.message, reply.index);
        let mut stack = div().id(id.clone()).flex().flex_col().min_w_0().gap_3();
        if !prose.trim().is_empty() {
            stack = stack.child(scoped_markdown(
                &id,
                &prose,
                reply.theme,
                "Assistant table",
                Some(&reply.scoper),
            ));
        }
        for item in parsed.components {
            let key = format!("{id}-{}", item.id);
            let expanded = self.0.borrow().expanded.as_ref() == Some(&key);
            let sheet = Sheet {
                key,
                item,
                studio: self.clone(),
                palette: reply.palette,
                expanded,
                stale: reply.stale,
            };
            if expanded {
                *workspace = Some(sheet.into_any_element());
            } else {
                stack = stack.child(sheet);
            }
        }
        if let Some(issue) = parsed.issue {
            let text = if issue == IssueCode::Partial.message() {
                partial_note(reply.running).to_owned()
            } else {
                format!("{issue} · original text retained")
            };
            stack = stack.child(notice(
                "model-ui-issue".into(),
                Role::Status,
                &text,
                reply.palette.warning_ink,
            ));
        }
        Some(
            stack
                .child(probe("model-ui-source".into()).child(TranscriptDisclosure {
                    id: format!("{id}-source").into(),
                    summary: "Original response".into(),
                    sections: vec![Section::Code {
                        language: "text",
                        text: safe_text(text),
                    }],
                    reasoning: false,
                    theme: reply.theme,
                    initially_open: false,
                    scoper: Some(reply.scoper),
                }))
                .into_any_element(),
        )
    }

    fn segments(
        &self,
        reply: &Reply<'_>,
        compiled: ycoding_client::atelier::Compiled,
    ) -> AnyElement {
        let id = format!("native-{}-{}-{}", reply.session, reply.message, reply.index);
        let blocks = self.blocks();
        blocks.enter(reply.session);
        let mut stack = div().id(id.clone()).flex().flex_col().min_w_0().gap_3();
        let mut owned = compiled.blocks;
        for (index, segment) in compiled.segments.into_iter().enumerate() {
            let probe_id = format!("segment-{}-{index}", reply.message);
            stack = match segment {
                Segment::Text(prose) if prose.trim().is_empty() => stack,
                Segment::Text(prose) => stack.child(probe(probe_id).child(scoped_markdown(
                    &format!("{id}-{index}"),
                    &prose,
                    reply.theme,
                    "Assistant table",
                    Some(&reply.scoper.nested(&format!("segment-{index}"))),
                ))),
                Segment::Block(block) => match owned.iter().position(|item| item.id == block) {
                    Some(position) => {
                        let block = owned.swap_remove(position);
                        let key = blocks.key_for(reply.message, reply.index as u64, &block.id);
                        let live_revision = block.revision;
                        let issue_detail = block.issue.and_then(|issue_index| {
                            compiled
                                .issues
                                .get(issue_index)
                                .map(|issue| format_issue_detail(issue.code.message(), &issue.path))
                        });
                        let comparison = self.retained_comparison_card(
                            &blocks,
                            &key,
                            live_revision,
                            reply.palette,
                        );
                        stack
                            .child(probe(probe_id).child(BlockView {
                                store: blocks.clone(),
                                key: key.clone(),
                                block,
                                palette: reply.palette,
                                stale: reply.stale,
                            }))
                            .when_some(issue_detail, |stack, detail| {
                                stack.child(
                                    notice(
                                        format!("patch-issue-{key}"),
                                        Role::Status,
                                        &format!("{detail} · last valid view retained"),
                                        reply.palette.warning_ink,
                                    )
                                    .px_3()
                                    .py_1()
                                    .rounded(px(6.))
                                    .bg(rgb(reply.palette.warning_tonal)),
                                )
                            })
                            .children(comparison)
                    }
                    None => stack,
                },
                Segment::Legacy(position) => match compiled.legacy.get(position) {
                    Some(item) => stack.child(Sheet {
                        key: format!("{id}-{}", item.id),
                        item: item.clone(),
                        studio: self.clone(),
                        palette: reply.palette,
                        expanded: false,
                        stale: reply.stale,
                    }),
                    None => stack,
                },
                Segment::Issue(position)
                    if compiled
                        .issues
                        .get(position)
                        .is_some_and(|issue| issue.code == IssueCode::Partial) =>
                {
                    stack.child(notice(
                        probe_id,
                        Role::Status,
                        partial_note(reply.running),
                        reply.palette.warning_ink,
                    ))
                }
                Segment::Issue(position) => {
                    let detail = compiled.issues.get(position).map_or_else(
                        || "Malformed UI component".to_owned(),
                        |issue| format_issue_detail(issue.code.message(), &issue.path),
                    );
                    let retry_key = format!("{id}-issue-{position}");
                    let retry_store = blocks.clone();
                    stack.child(
                        notice(
                            probe_id,
                            Role::Alert,
                            &format!("{detail} · original text retained"),
                            reply.palette.warning_ink,
                        )
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .px_3()
                        .py_2()
                        .rounded(px(6.))
                        .border_1()
                        .border_color(rgb(reply.palette.warning_graphic))
                        .bg(rgb(reply.palette.warning_tonal))
                        .child(shell::text_action(
                            action_button_with_context(
                                format!("retry-issue-{retry_key}"),
                                "Retry".to_owned(),
                                "Reload Session answer after failed UI update".to_owned(),
                                None,
                                Rc::new(move |cx| {
                                    retry_store.retry_update(&retry_key);
                                    cx.refresh_windows();
                                }),
                            ),
                            reply.palette,
                        )),
                    )
                }
                Segment::Pending => stack.child(
                    notice(
                        probe_id,
                        Role::Status,
                        "Composing an interactive view…",
                        reply.palette.secondary_ink,
                    )
                    .min_h(px(120.))
                    .rounded(px(8.))
                    .bg(rgb(reply.palette.recess))
                    .p_3(),
                ),
            };
        }
        stack
            .child(probe("model-ui-source".into()).child(TranscriptDisclosure {
                id: format!("{id}-source").into(),
                summary: "Original response".into(),
                sections: vec![Section::Code {
                    language: "text",
                    text: safe_text(reply.text),
                }],
                reasoning: false,
                theme: reply.theme,
                initially_open: false,
                scoper: Some(reply.scoper.clone()),
            }))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_composition_notice_is_named_for_accessibility_by_its_full_text() {
        use gpui::{Element as _, IntoElement as _};
        let text = "Partial UI composition (fence) · original text retained";
        let line = notice("issue".into(), Role::Alert, text, 0).into_element();
        assert_eq!(line.a11y_role(), Some(Role::Alert));
        let mut node = gpui::accesskit::Node::new(Role::Alert);
        line.write_a11y_info(&mut node);
        assert_eq!(node.label(), Some(text));
    }

    #[test]
    fn a_cut_off_view_is_called_interrupted_only_once_the_reply_has_ended() {
        assert!(partial_note(false).starts_with("Interrupted update"));
        assert!(partial_note(true).starts_with("Composing"));
    }

    #[test]
    fn issue_detail_keeps_safe_paths_and_drops_raw_json_fragments() {
        assert_eq!(
            format_issue_detail("Stale UI block revision", "bike"),
            "Stale UI block revision (bike)"
        );
        assert_eq!(
            format_issue_detail("Malformed UI component", r#"{"v":2,"op":"patch"}"#),
            "Malformed UI component"
        );
        assert_eq!(
            format_issue_detail("Malformed UI component", "   "),
            "Malformed UI component"
        );
    }
}
