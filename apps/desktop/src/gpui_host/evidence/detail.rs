use super::*;
use crate::{
    companion::patch::{self, Cell, Kind, Row},
    gpui_host::{self, companion},
    reasoning_markdown::{code_scroll_target, language_label},
};
use std::ops::RangeInclusive;

const PAGE: usize = 12;

#[derive(Clone, Copy, Default, PartialEq)]
pub(in crate::gpui_host) enum Mode {
    #[default]
    Auto,
    Unified,
    Before,
    After,
}

impl Mode {
    fn split(self, width: f32) -> bool {
        self == Self::Auto && presentation::DiffView::Auto.uses_split(width)
    }
}

#[derive(Clone, Default)]
struct Options {
    mode: Mode,
    structured: bool,
    unwrapped: bool,
    hide_numbers: bool,
    page: usize,
    marked: Option<(usize, usize)>,
    scroll: ScrollHandle,
}

impl Options {
    fn selection(&self) -> Option<RangeInclusive<usize>> {
        self.marked.map(|(a, b)| a.min(b)..=a.max(b))
    }
}

#[derive(Default)]
pub(in crate::gpui_host) struct Display(HashMap<String, Options>);

#[derive(Clone)]
pub(in crate::gpui_host) enum Change {
    Layout(String, Mode),
    Structured(String),
    Wrap(String),
    Numbers(String),
    Page(String, usize),
    Select(String, usize, bool),
}

impl Display {
    fn options(&self, key: &str) -> Options {
        self.0.get(key).cloned().unwrap_or_default()
    }

    pub(in crate::gpui_host) fn apply(&mut self, change: Change) {
        let key = match &change {
            Change::Layout(key, _)
            | Change::Structured(key)
            | Change::Wrap(key)
            | Change::Numbers(key)
            | Change::Page(key, _)
            | Change::Select(key, ..) => key,
        };
        let options = self.0.entry(key.clone()).or_default();
        match change {
            Change::Layout(_, mode) => options.mode = mode,
            Change::Structured(_) => options.structured = !options.structured,
            Change::Wrap(_) => {
                options.unwrapped = !options.unwrapped;
                options.scroll = ScrollHandle::new();
                return;
            }
            Change::Numbers(_) => {
                options.hide_numbers = !options.hide_numbers;
                return;
            }
            Change::Page(_, page) => {
                options.page = page;
                options.marked = None;
                return;
            }
            Change::Select(_, index, extend) => {
                let start = options
                    .marked
                    .filter(|_| extend)
                    .map_or(index, |(start, _)| start);
                options.marked = Some((start, index));
                return;
            }
        }
        options.page = 0;
        options.marked = None;
        options.scroll = ScrollHandle::new();
    }
}

fn output_text(item: &view::ToolItem, structured: bool) -> Option<String> {
    if structured {
        return item.structured.clone();
    }
    let error = item.error.as_ref().map(|error| match &error.kind {
        Some(kind) => format!("Error ({kind}): {}", error.message),
        None => format!("Error: {}", error.message),
    });
    match (error, &item.output) {
        (Some(error), Some(text)) => Some(format!("{error}\n{text}")),
        (error, text) => error.or_else(|| text.clone()),
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Line<'a> {
    Diff(Row<'a>),
    Code(Cell<'a>),
    Partial(&'a str),
    Text(&'a str),
}

impl Line<'_> {
    fn copy(self) -> String {
        match self {
            Self::Diff(Row::Hunk(text)) | Self::Text(text) | Self::Partial(text) => text.into(),
            Self::Code(cell) => cell.text.into(),
            Self::Diff(Row::Line { old, new }) => match (old, new) {
                (Some(cell), _) if cell.kind == Kind::Context => format!(" {}", cell.text),
                (Some(old), Some(new)) => format!("-{}\n+{}", old.text, new.text),
                (Some(old), None) => format!("-{}", old.text),
                (None, Some(new)) => format!("+{}", new.text),
                (None, None) => String::new(),
            },
        }
    }
}

fn patch_rows<'a>(parsed: &patch::Patch<'a>, mode: Mode, width: f32) -> Vec<Line<'a>> {
    if mode.split(width) {
        return parsed.split.iter().copied().map(Line::Diff).collect();
    }
    parsed
        .unified
        .iter()
        .filter_map(|&row| match (mode, row) {
            (Mode::Before, Row::Line { old, .. }) => old.map(Line::Code),
            (Mode::After, Row::Line { new, .. }) => new.map(Line::Code),
            _ => Some(Line::Diff(row)),
        })
        .collect()
}

struct Detail<'a> {
    key: String,
    options: Options,
    rows: Vec<Line<'a>>,
    original: Option<&'a str>,
    split: bool,
    language: &'static str,
    errors: usize,
    palette: ShellPalette,
}

fn copy_button(
    key: &str,
    selected: bool,
    palette: ShellPalette,
    copy: Rc<dyn Fn(&mut App)>,
) -> Stateful<Div> {
    let click = copy.clone();
    let text = if selected { "Copy rows" } else { "Copy all" };
    shell::text_action(
        div()
            .debug_selector(|| format!("{key}-copy"))
            .id(format!("{key}-copy"))
            .role(Role::Button)
            .aria_label(if selected {
                "Copy selected rows"
            } else {
                "Copy all captured text"
            })
            .focusable()
            .tab_stop(true)
            .cursor_pointer()
            .child(text)
            .on_click(move |event, _, cx| {
                if !event.is_keyboard() {
                    click(cx);
                }
                cx.stop_propagation();
            })
            .on_key_down(move |event, _, cx| {
                if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                    copy(cx);
                    cx.stop_propagation();
                }
            }),
        palette,
    )
    .min_w(px(94.))
    .flex_none()
}

impl Detail<'_> {
    fn row(&self, line: Line<'_>, index: usize) -> Div {
        let palette = self.palette;
        let numbers = !self.options.hide_numbers;
        let (number, text) = match line {
            Line::Diff(row) => return companion::diff_row(row, self.split, numbers, palette),
            Line::Partial(text) => return companion::partial_line(text, palette),
            Line::Code(cell) => (cell.number, cell.text),
            Line::Text(text) => ((index + 1) as u64, text),
        };
        let spans = crate::reasoning_syntax::styled_spans(self.language, text, &palette);
        let text = gpui::StyledText::new(text.to_owned()).with_highlights(spans.into_iter().map(
            |(range, style)| {
                (
                    range,
                    gpui::HighlightStyle {
                        color: style.color.map(|color| rgb(color).into()),
                        font_style: style.italic.then_some(gpui::FontStyle::Italic),
                        ..Default::default()
                    },
                )
            },
        ));
        div()
            .flex()
            .w_full()
            .min_w_0()
            .px_1()
            .when(index < self.errors, |row| {
                row.text_color(rgb(palette.danger_ink))
            })
            .when(
                numbers && (self.rows.len() > 1 || matches!(line, Line::Code(_))),
                |row| {
                    row.child(
                        div()
                            .w(px(52.))
                            .flex_none()
                            .text_color(rgb(palette.secondary_ink))
                            .child(number.to_string()),
                    )
                },
            )
            .child(div().flex_1().min_w_0().child(text))
    }

    fn render(self, desktop: &Desktop, mut controls: Div, heading: Option<Div>) -> AnyElement {
        let Self {
            key,
            options,
            rows,
            palette,
            ..
        } = &self;
        let palette = *palette;
        let count = rows.len();
        let pages = count.div_ceil(PAGE).max(1);
        let page = options.page.min(pages - 1);
        let start = page * PAGE;
        let end = (start + PAGE).min(count);
        let selected = options
            .selection()
            .filter(|range| *range.start() >= start && *range.end() < end);
        let change = |id: &str, text: &str, pressed, change| {
            shell::text_action(
                desktop.button(
                    format!("{key}-{id}"),
                    text,
                    pressed,
                    gpui_host::Action::Evidence(Action::Display(change)),
                ),
                palette,
            )
            .flex_none()
        };
        if !matches!(rows.first(), Some(Line::Partial(_))) && count > 1 {
            controls = controls.child(change(
                "numbers",
                "Line numbers",
                Some(!options.hide_numbers),
                Change::Numbers(key.clone()),
            ));
        }
        controls = controls.child(change(
            "wrap",
            "Wrap lines",
            Some(!options.unwrapped),
            Change::Wrap(key.clone()),
        ));
        let text = if let Some(range) = &selected {
            rows[range.clone()]
                .iter()
                .map(|row| row.copy())
                .collect::<Vec<_>>()
                .join("\n")
        } else if let Some(original) = self.original {
            original.to_owned()
        } else {
            rows.iter()
                .filter(|line| matches!(line, Line::Code(_)))
                .map(|row| row.copy())
                .collect::<Vec<_>>()
                .join("\n")
        };
        let ui = desktop.transcript_ui.clone();
        let copy = Rc::new(move |cx: &mut App| ui.copy(text.clone(), cx));
        controls = controls.child(copy_button(key, selected.is_some(), palette, copy.clone()));
        if pages > 1 {
            for (id, text, target) in [
                ("previous", "Previous", page.checked_sub(1)),
                ("next", "Next", (page + 1 < pages).then_some(page + 1)),
            ] {
                controls = controls.child(match target {
                    Some(target) => change(id, text, None, Change::Page(key.clone(), target)),
                    None => gpui_view::disabled_button(format!("{key}-{id}"), text, text.into())
                        .min_h(px(32.)),
                });
            }
            controls = controls.child(label(
                format!("{}–{end} of {count}", start + 1),
                palette.secondary_ink,
            ));
        }
        let header_rows = usize::from(heading.is_some());
        let bounds = Rc::new(RefCell::new(Vec::new()));
        let measured = bounds.clone();
        let mut body = column()
            .w_full()
            .gap_0()
            .children(heading)
            .on_children_prepainted(move |children, _, _| *measured.borrow_mut() = children);
        let visible = &rows[start..end];
        if options.unwrapped {
            let longest = visible
                .iter()
                .map(|line| line.copy().chars().count())
                .max()
                .unwrap_or_default();
            let width = (longest as f32 * 12. + 112.) * if self.split { 2. } else { 1. };
            body = body.flex_none().whitespace_nowrap().min_w(px(width));
        }
        for (offset, &line) in visible.iter().enumerate() {
            let index = start + offset;
            let marked = selected
                .as_ref()
                .is_some_and(|range| range.contains(&index));
            let sender = desktop.sender.clone();
            let key = key.clone();
            let clear = selected
                .as_ref()
                .is_some_and(|range| *range.start() == index && *range.end() == index);
            body = body.child(
                div()
                    .relative()
                    .w_full()
                    .min_w_0()
                    .min_h(px(18.))
                    .border_l_2()
                    .border_color(if marked {
                        rgb(palette.accent_graphic).into()
                    } else {
                        gpui::transparent_black()
                    })
                    .child(self.row(line, index))
                    .when(marked, |row| {
                        row.child(div().absolute().inset_0().bg(gpui::rgba(palette.selection)))
                    })
                    .on_mouse_down(gpui::MouseButton::Left, move |event, _, _| {
                        let change = if clear && !event.modifiers.shift {
                            Change::Page(key.clone(), page)
                        } else {
                            Change::Select(key.clone(), index, event.modifiers.shift)
                        };
                        let _ =
                            sender.try_send(gpui_host::Action::Evidence(Action::Display(change)));
                    }),
            );
        }
        let scroll = options.scroll.clone();
        let unwrapped = options.unwrapped;
        let cursor = options
            .marked
            .map(|(_, cursor)| cursor)
            .filter(|i| (start..end).contains(i));
        let sender = desktop.sender.clone();
        let outer = desktop.evidence.scroll.clone();
        let key = key.clone();
        let keys = move |event: &gpui::KeyDownEvent, window: &mut Window, cx: &mut App| {
            let stroke = &event.keystroke;
            let mods = stroke.modifiers;
            if mods.platform && stroke.key == "c" {
                copy(cx);
            } else if mods.platform || mods.control || mods.alt {
                return;
            } else if matches!(stroke.key.as_str(), "space" | "pageup" | "pagedown") {
                let target = match stroke.key.as_str() {
                    "pageup" => page.saturating_sub(1),
                    "pagedown" => (page + 1).min(pages - 1),
                    _ => page,
                };
                let _ = sender.try_send(gpui_host::Action::Evidence(Action::Display(
                    Change::Page(key.clone(), target),
                )));
            } else if matches!(stroke.key.as_str(), "up" | "down") && end > start {
                let index = match (cursor, stroke.key.as_str()) {
                    (None, _) => start,
                    (Some(index), "up") => index.saturating_sub(1).max(start),
                    (Some(index), _) => (index + 1).min(end - 1),
                };
                if let Some(row) = bounds.borrow().get(index - start + header_rows) {
                    let viewport = outer.bounds();
                    let mut offset = outer.offset();
                    if row.top() < viewport.top() || row.size.height >= viewport.size.height {
                        offset.y += viewport.top() - row.top();
                    } else if row.bottom() > viewport.bottom() {
                        offset.y -= row.bottom() - viewport.bottom();
                    }
                    outer.set_offset(offset);
                }
                let _ = sender.try_send(gpui_host::Action::Evidence(Action::Display(
                    Change::Select(key.clone(), index, mods.shift),
                )));
            } else if unwrapped
                && let Some(target) = code_scroll_target(
                    &stroke.key,
                    scroll.offset().x.into(),
                    scroll.max_offset().x.into(),
                )
            {
                scroll.set_offset(gpui::point(px(target), px(0.)));
                window.refresh();
            } else {
                return;
            }
            cx.stop_propagation();
        };
        let viewport = div().id(format!("{}-lines", self.key))
            .scene_probe(&format!("{}-lines", self.key))
            .role(Role::Region)
            .aria_label("Recorded lines. Up and Down select a row, Shift extends, Space clears, Command C copies. Page Up and Page Down change pages.")
            .focusable().tab_stop(true).focus_visible(move |style| style.shadow(shell::glow(palette)))
            .flex().w_full().min_w_0().flex_none().py_1().font_family("Menlo").text_size(gpui::rems(0.75)).line_height(gpui::rems(1.125))
            .bg(rgb(palette.recess)).text_color(rgb(palette.ink))
            .when(unwrapped, |view| view.overflow_x_scroll().track_scroll(&options.scroll))
            .child(body)
            .on_key_down(keys);
        column()
            .w_full()
            .flex_none()
            .gap_0()
            .child(controls)
            .child(viewport)
            .into_any_element()
    }
}

fn toolbar() -> Div {
    div()
        .w_full()
        .min_w_0()
        .flex()
        .items_center()
        .flex_wrap()
        .gap_1()
}

impl Desktop {
    pub(in crate::gpui_host) fn evidence_patch(
        &self,
        path: &str,
        patch: &str,
        width: f32,
        palette: ShellPalette,
    ) -> AnyElement {
        if patch.trim().is_empty() {
            return label(
                "No text patch was captured for this file.",
                palette.secondary_ink,
            )
            .into_any_element();
        }
        let key = format!("evidence-patch-{path}");
        let options = self.evidence.display.options(&key);
        let source = view::safe_text(patch);
        let mut controls = toolbar();
        let mut heading = None;
        let mut split = false;
        let mut original = Some(source.as_str());
        let rows = if let Some(parsed) = patch::parse(&source) {
            split = options.mode.split(width);
            for (text, mode) in [
                ("Auto split", Mode::Auto),
                ("Unified", Mode::Unified),
                ("Before", Mode::Before),
                ("After", Mode::After),
            ] {
                let action = Action::Display(Change::Layout(key.clone(), mode));
                controls = controls.child(shell::text_action(
                    self.button(
                        format!("{key}-{text}"),
                        text,
                        Some(options.mode == mode),
                        gpui_host::Action::Evidence(action),
                    ),
                    palette,
                ));
            }
            if matches!(options.mode, Mode::Before | Mode::After) {
                original = None;
                controls = controls.child(label("Captured lines only", palette.secondary_ink));
            } else {
                heading = Some(companion::diff_heading(
                    split,
                    !options.hide_numbers,
                    palette,
                ));
            }
            patch_rows(&parsed, options.mode, width)
        } else {
            controls = controls.child(label(
                "Captured text · full diff unavailable",
                palette.warning_ink,
            ));
            source.lines().map(Line::Partial).collect()
        };
        if original.is_none() && !rows.iter().any(|line| matches!(line, Line::Code(_))) {
            return column()
                .child(controls)
                .child(label(
                    "No lines captured on this side.",
                    palette.secondary_ink,
                ))
                .into_any_element();
        }
        let language = language_label(path.rsplit_once('.').map_or("", |(_, suffix)| suffix));
        Detail {
            key,
            options,
            rows,
            original,
            split,
            language,
            errors: 0,
            palette,
        }
        .render(self, controls, heading)
    }

    pub(in crate::gpui_host) fn evidence_output(
        &self,
        item: &view::ToolItem,
        width: f32,
        palette: ShellPalette,
    ) -> AnyElement {
        let key = format!("evidence-output-{}", item.id);
        let options = self.evidence.display.options(&key);
        let mut controls = toolbar().when(width < 480., |row| row.gap_0());
        if item.structured.is_some() || options.structured {
            controls = controls.child(shell::text_action(
                self.button(
                    format!("{key}-structured"),
                    "Structured",
                    Some(options.structured),
                    gpui_host::Action::Evidence(Action::Display(Change::Structured(key.clone()))),
                ),
                palette,
            ));
        }
        let Some(source) = output_text(item, options.structured) else {
            let message = if options.structured {
                "Structured output unavailable."
            } else {
                "No plain output recorded."
            };
            return controls
                .child(label(message, palette.secondary_ink))
                .into_any_element();
        };
        let language = if options.structured {
            if serde_json::from_str::<serde_json::Value>(&source).is_err() {
                controls = controls.child(label(
                    "Incomplete or invalid JSON · captured text",
                    palette.warning_ink,
                ));
                "text"
            } else {
                "JSON"
            }
        } else {
            "text"
        };
        let errors = if options.structured {
            0
        } else {
            item.error
                .as_ref()
                .map_or(0, |error| error.message.lines().count())
        };
        Detail {
            key,
            options,
            rows: source.lines().map(Line::Text).collect(),
            original: Some(&source),
            split: false,
            language,
            errors,
            palette,
        }
        .render(self, controls, None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_and_structured_views_never_copy_the_tool_arguments() {
        let item = view::build_tool_item(&ui::MessagePart::Tool {
            id: "part_test".into(),
            name: "shell".into(),
            status: "failed".into(),
            input: r#"{"command":"omitted argument"}"#.into(),
            content: vec!["expected 12 rows\nreceived 11".into()],
            executed: Some(true),
            time: ui::ToolTime {
                created: None,
                ran: None,
                completed: None,
            },
            structured: Some(r#"{"exit":1}"#.into()),
            result: None,
            error: Some(ui::ToolError {
                kind: Some("exec".into()),
                message: "exit 1".into(),
            }),
        })
        .unwrap();
        assert_eq!(
            output_text(&item, false).as_deref(),
            Some("Error (exec): exit 1\nexpected 12 rows\nreceived 11")
        );
        assert_eq!(output_text(&item, true).as_deref(), Some(r#"{"exit":1}"#));
        let empty = view::ToolItem {
            output: None,
            error: None,
            structured: None,
            ..item
        };
        assert_eq!(output_text(&empty, false), None);
        assert_eq!(output_text(&empty, true), None);
    }

    #[test]
    fn diff_reflows_without_guessing_missing_lines_or_copying_gutters() {
        let source = "@@ -2,2 +7,2 @@\n keep\n-old\n+new\n";
        let parsed = patch::parse(source).unwrap();
        let split = patch_rows(&parsed, Mode::Auto, 768.);
        assert_eq!(split.len(), 3);
        assert_eq!(split[2].copy(), "-old\n+new");
        assert_eq!(
            patch_rows(&parsed, Mode::Auto, 767.),
            patch_rows(&parsed, Mode::Unified, 1000.)
        );
        assert_eq!(patch_rows(&parsed, Mode::Before, 320.)[2].copy(), "old");
        assert_eq!(patch_rows(&parsed, Mode::After, 320.)[2].copy(), "new");
        assert!(patch::parse("@@ -1 +1 @@\n-old").is_none());
    }

    #[test]
    fn paging_and_line_selection_are_local_to_each_attempt() {
        let mut display = Display::default();
        display.apply(Change::Select("a".into(), 1, false));
        display.apply(Change::Select("a".into(), 0, true));
        assert_eq!(display.options("a").selection(), Some(0..=1));
        display.apply(Change::Page("a".into(), 1));
        display.apply(Change::Wrap("a".into()));
        assert!(display.options("a").selection().is_none());
        assert_eq!(display.options("a").page, 1);
        assert!(display.options("a").unwrapped);
        assert!(!display.options("b").unwrapped);
        assert_eq!(display.options("b").page, 0);
        display.apply(Change::Structured("a".into()));
        assert_eq!(display.options("a").page, 0);
    }

    #[gpui::test]
    fn copy_control_dispatches_once_per_keyboard_or_pointer_action(cx: &mut gpui::TestAppContext) {
        struct Controls(Rc<std::cell::Cell<usize>>);

        impl Render for Controls {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let copies = self.0.clone();
                copy_button(
                    "output",
                    true,
                    presentation::shell_palette("dark", true),
                    Rc::new(move |_| copies.set(copies.get() + 1)),
                )
            }
        }

        let copies = Rc::new(std::cell::Cell::new(0));
        let observed = copies.clone();
        let (_, cx) = cx.add_window_view(move |_, _| Controls(observed));
        cx.update(|window, cx| window.focus_next(cx));
        cx.simulate_keystrokes("enter");
        assert_eq!(copies.get(), 1);
        let target = cx.debug_bounds("output-copy").unwrap();
        cx.simulate_click(target.center(), Default::default());
        assert_eq!(copies.get(), 2);
    }
}
