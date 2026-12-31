use std::{cell::RefCell, cmp::Ordering, collections::HashMap, ops::Range, rc::Rc, time::Duration};

use gpui::{
    AnyElement, AnyWindowHandle, App, Bounds, ClipboardItem, DispatchPhase, HighlightStyle,
    MouseButton, MouseMoveEvent, MouseUpEvent, Pixels, Point, Role, ScrollHandle, SharedString,
    StyledText, TextLayout, Window, div, prelude::*, px, rgb, rgba,
};

use crate::{
    gpui_host::icons::{self, Icon},
    reasoning_markdown::{Link, LinkTarget, Style},
    ui::{self, Intent, PendingInputAction},
    view::ResolvedLink,
};

const EDGE_ZONE: f32 = 32.;
const AUTOSCROLL_TICK: Duration = Duration::from_millis(16);
const FEEDBACK_LIFETIME: Duration = Duration::from_millis(2600);
const LAUNCHABLE_EXTENSIONS: [&str; 14] = [
    "app", "command", "sh", "zsh", "bash", "terminal", "tool", "pkg", "dmg", "workflow", "scpt",
    "jar", "action", "webloc",
];

#[derive(Clone, Debug, Eq, PartialEq)]
struct Caret {
    key: SharedString,
    index: usize,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Granularity {
    Char,
    Word,
    Line,
}

struct Segment {
    ordinal: usize,
    frame: u64,
    text: SharedString,
    layout: TextLayout,
    group: SharedString,
    markdown: SharedString,
    cell: Option<(usize, usize)>,
}

struct Withdrawal {
    message_id: String,
    seen_busy: bool,
}

struct Feedback {
    text: String,
    error: bool,
}

struct Model {
    view: Option<gpui::EntityId>,
    frame: u64,
    reorder: bool,
    segments: HashMap<SharedString, Segment>,
    anchor: Option<Caret>,
    head: Option<Caret>,
    origin: Option<(Caret, Caret)>,
    granularity: Granularity,
    pointer: Option<Point<Pixels>>,
    dragging: bool,
    autoscroll: bool,
    hover: Option<(SharedString, Range<usize>)>,
    withdrawal: Option<Withdrawal>,
    still_queued: Option<String>,
    pending_edit: Option<(u64, String, ui::PendingInput)>,
    feedback: Option<Feedback>,
    feedback_sequence: u64,
    revision: Option<u64>,
    session_id: Option<String>,
    directory: Option<String>,
    has_artifact: bool,
    submit: Option<Rc<dyn Fn(Intent)>>,
    selection: u32,
    linked_files: HashMap<(SharedString, String), LinkedFile>,
}

struct LinkedFile {
    text: SharedString,
    directory: Option<String>,
    present: bool,
}

impl Default for Model {
    fn default() -> Self {
        Self {
            view: None,
            frame: 0,
            reorder: false,
            segments: HashMap::new(),
            anchor: None,
            head: None,
            origin: None,
            granularity: Granularity::Char,
            pointer: None,
            dragging: false,
            autoscroll: false,
            hover: None,
            withdrawal: None,
            still_queued: None,
            pending_edit: None,
            feedback: None,
            feedback_sequence: 0,
            revision: None,
            session_id: None,
            directory: None,
            has_artifact: false,
            submit: None,
            selection: crate::presentation::shell_palette("dark", true).selection,
            linked_files: HashMap::new(),
        }
    }
}

fn word_class(character: char) -> u8 {
    if character.is_alphanumeric() || character == '_' {
        0
    } else if character.is_whitespace() {
        1
    } else {
        2
    }
}

fn word_range(text: &str, index: usize) -> Range<usize> {
    let index = text.floor_char_boundary(index.min(text.len()));
    let probe = text[index..]
        .chars()
        .next()
        .map(|character| (index, character))
        .or_else(|| text[..index].char_indices().next_back());
    let Some((at, character)) = probe else {
        return 0..0;
    };
    let class = word_class(character);
    let start = text[..at]
        .char_indices()
        .rev()
        .take_while(|(_, other)| word_class(*other) == class)
        .last()
        .map_or(at, |(offset, _)| offset);
    let end = at
        + character.len_utf8()
        + text[at + character.len_utf8()..]
            .chars()
            .take_while(|other| word_class(*other) == class)
            .map(char::len_utf8)
            .sum::<usize>();
    start..end
}

fn line_range(text: &str, index: usize) -> Range<usize> {
    let index = text.floor_char_boundary(index.min(text.len()));
    let start = text[..index].rfind('\n').map_or(0, |at| at + 1);
    let end = text[index..].find('\n').map_or(text.len(), |at| index + at);
    start..end
}

fn edge_velocity(viewport: Bounds<Pixels>, y: Pixels) -> f32 {
    let top = f32::from(viewport.top());
    let bottom = f32::from(viewport.bottom());
    let y = f32::from(y);
    if y < top + EDGE_ZONE {
        -(2. + ((top + EDGE_ZONE - y) * 0.5).min(46.))
    } else if y > bottom - EDGE_ZONE {
        2. + ((y - (bottom - EDGE_ZONE)) * 0.5).min(46.)
    } else {
        0.
    }
}

fn distance(point: Point<Pixels>, bounds: Bounds<Pixels>) -> (f32, f32) {
    let outside = |value: f32, low: f32, high: f32| {
        if value < low {
            low - value
        } else if value > high {
            value - high
        } else {
            0.
        }
    };
    (
        outside(
            f32::from(point.y),
            f32::from(bounds.top()),
            f32::from(bounds.bottom()),
        ),
        outside(
            f32::from(point.x),
            f32::from(bounds.left()),
            f32::from(bounds.right()),
        ),
    )
}

impl Model {
    fn compare(&self, left: &Caret, right: &Caret) -> Option<Ordering> {
        let left_ordinal = self.segments.get(&left.key)?.ordinal;
        let right_ordinal = self.segments.get(&right.key)?.ordinal;
        Some(
            left_ordinal
                .cmp(&right_ordinal)
                .then(left.index.cmp(&right.index)),
        )
    }

    fn normalized(&self) -> Option<(Caret, Caret)> {
        let anchor = self.anchor.clone()?;
        let head = self.head.clone()?;
        match self.compare(&anchor, &head)? {
            Ordering::Greater => Some((head, anchor)),
            _ => Some((anchor, head)),
        }
    }

    fn collapsed(&self) -> bool {
        self.normalized().is_none_or(|(start, end)| start == end)
    }

    fn highlight(&self, key: &SharedString) -> Option<Range<usize>> {
        let (start, end) = self.normalized()?;
        let segment = self.segments.get(key)?;
        let first = self.segments.get(&start.key)?.ordinal;
        let last = self.segments.get(&end.key)?.ordinal;
        if segment.ordinal < first || segment.ordinal > last {
            return None;
        }
        let from = if segment.ordinal == first {
            start.index
        } else {
            0
        };
        let to = if segment.ordinal == last {
            end.index
        } else {
            segment.text.len()
        };
        let to = segment.text.floor_char_boundary(to.min(segment.text.len()));
        let from = segment.text.floor_char_boundary(from.min(to));
        (from < to).then_some(from..to)
    }

    fn index_in(&self, key: &SharedString, point: Point<Pixels>) -> Option<usize> {
        let segment = self.segments.get(key)?;
        let index = match segment.layout.index_for_position(point) {
            Ok(index) | Err(index) => index,
        };
        Some(
            segment
                .text
                .floor_char_boundary(index.min(segment.text.len())),
        )
    }

    fn resolve(&self, point: Point<Pixels>) -> Option<Caret> {
        let key = self
            .segments
            .iter()
            .map(|(key, segment)| (distance(point, segment.layout.bounds()), key))
            .min_by(|(left, _), (right, _)| left.partial_cmp(right).unwrap_or(Ordering::Equal))?
            .1
            .clone();
        Some(Caret {
            index: self.index_in(&key, point)?,
            key,
        })
    }

    fn expand(&self, caret: &Caret, granularity: Granularity) -> (Caret, Caret) {
        let Some(segment) = self.segments.get(&caret.key) else {
            return (caret.clone(), caret.clone());
        };
        let span = match granularity {
            Granularity::Char => return (caret.clone(), caret.clone()),
            Granularity::Word => word_range(&segment.text, caret.index),
            Granularity::Line => line_range(&segment.text, caret.index),
        };
        (
            Caret {
                key: caret.key.clone(),
                index: span.start,
            },
            Caret {
                key: caret.key.clone(),
                index: span.end,
            },
        )
    }

    fn begin(
        &mut self,
        key: SharedString,
        index: usize,
        clicks: usize,
        extend: bool,
        point: Point<Pixels>,
    ) {
        let caret = Caret { key, index };
        match self
            .anchor
            .clone()
            .filter(|anchor| extend && self.segments.contains_key(&anchor.key))
        {
            Some(anchor) => {
                self.granularity = Granularity::Char;
                self.origin = Some((anchor.clone(), anchor.clone()));
                self.anchor = Some(anchor);
                self.head = Some(caret);
            }
            None => {
                self.granularity = match clicks {
                    0 | 1 => Granularity::Char,
                    2 => Granularity::Word,
                    _ => Granularity::Line,
                };
                let (start, end) = self.expand(&caret, self.granularity);
                self.origin = Some((start.clone(), end.clone()));
                self.anchor = Some(start);
                self.head = Some(end);
            }
        }
        self.dragging = true;
        self.pointer = Some(point);
        self.hover = None;
    }

    fn drag_to(&mut self, point: Point<Pixels>) -> bool {
        let Some(target) = self.resolve(point) else {
            return false;
        };
        let Some((origin_start, origin_end)) = self.origin.clone() else {
            return false;
        };
        let (target_start, target_end) = self.expand(&target, self.granularity);
        let (anchor, head) = if self.compare(&target_start, &origin_start) == Some(Ordering::Less) {
            (origin_end, target_start)
        } else {
            (origin_start, target_end)
        };
        let changed = self.anchor.as_ref() != Some(&anchor) || self.head.as_ref() != Some(&head);
        self.anchor = Some(anchor);
        self.head = Some(head);
        changed
    }

    fn select_all(&mut self) {
        let mut ordered = self.segments.iter().collect::<Vec<_>>();
        ordered.sort_by_key(|(_, segment)| segment.ordinal);
        let (Some((first, _)), Some((last, segment))) = (ordered.first(), ordered.last()) else {
            return;
        };
        self.anchor = Some(Caret {
            key: (*first).clone(),
            index: 0,
        });
        self.head = Some(Caret {
            key: (*last).clone(),
            index: segment.text.len(),
        });
        self.origin = None;
    }

    fn clear_selection(&mut self) {
        self.anchor = None;
        self.head = None;
        self.origin = None;
    }

    fn selected_markdown(&self) -> Option<String> {
        let (start, end) = self.normalized()?;
        if start == end {
            return None;
        }
        let first = self.segments.get(&start.key)?.ordinal;
        let last = self.segments.get(&end.key)?.ordinal;
        let mut group_sizes = HashMap::<&SharedString, usize>::new();
        let mut covered = self
            .segments
            .values()
            .inspect(|segment| *group_sizes.entry(&segment.group).or_default() += 1)
            .filter(|segment| (first..=last).contains(&segment.ordinal))
            .collect::<Vec<_>>();
        covered.sort_by_key(|segment| segment.ordinal);
        let mut groups: Vec<Vec<(&Segment, Range<usize>)>> = Vec::new();
        for segment in covered {
            let from = if segment.ordinal == first {
                start.index
            } else {
                0
            };
            let to = if segment.ordinal == last {
                end.index
            } else {
                segment.text.len()
            };
            let to = segment.text.floor_char_boundary(to.min(segment.text.len()));
            let from = segment.text.floor_char_boundary(from.min(to));
            if from == to {
                continue;
            }
            match groups.last_mut() {
                Some(group) if group[0].0.group == segment.group => group.push((segment, from..to)),
                _ => groups.push(vec![(segment, from..to)]),
            }
        }
        let pieces = groups
            .into_iter()
            .map(|group| {
                let complete = group_sizes.get(&group[0].0.group) == Some(&group.len())
                    && group.iter().all(|(segment, range)| {
                        range.start == 0 && range.end == segment.text.len()
                    });
                if complete {
                    return group[0].0.markdown.to_string();
                }
                let mut text = String::new();
                let mut previous_row = None;
                for (segment, range) in &group {
                    if let Some(last_row) = previous_row {
                        text.push(if segment.cell.map(|(row, _)| row) == last_row {
                            '\t'
                        } else {
                            '\n'
                        });
                    }
                    previous_row = Some(segment.cell.map(|(row, _)| row));
                    text.push_str(&segment.text[range.clone()]);
                }
                text
            })
            .filter(|piece| !piece.trim().is_empty())
            .collect::<Vec<_>>();
        (!pieces.is_empty()).then(|| pieces.join("\n\n"))
    }

    fn register(&mut self, key: SharedString, segment: Segment) {
        if self
            .segments
            .get(&key)
            .is_none_or(|known| known.group != segment.group)
        {
            self.reorder = true;
        }
        let ordinal = self.segments.get(&key).map_or(0, |known| known.ordinal);
        self.segments.insert(key, Segment { ordinal, ..segment });
    }

    fn finish_frame(&mut self) -> bool {
        let frame = self.frame;
        let before = self.segments.len();
        self.segments.retain(|_, segment| segment.frame == frame);
        self.frame += 1;
        let mut refresh = std::mem::take(&mut self.reorder) || before != self.segments.len();
        if refresh {
            let mut order = self
                .segments
                .iter()
                .map(|(key, segment)| {
                    let bounds = segment.layout.bounds();
                    (
                        key.clone(),
                        f32::from(bounds.top()).round() as i64,
                        f32::from(bounds.left()).round() as i64,
                    )
                })
                .collect::<Vec<_>>();
            order.sort_by_key(|(_, top, left)| (*top, *left));
            for (ordinal, (key, _, _)) in order.into_iter().enumerate() {
                if let Some(segment) = self.segments.get_mut(&key) {
                    segment.ordinal = ordinal;
                }
            }
        }
        if !self.dragging
            && [&self.anchor, &self.head]
                .into_iter()
                .flatten()
                .any(|caret| !self.segments.contains_key(&caret.key))
        {
            self.clear_selection();
            refresh = true;
        }
        if self.dragging
            && let Some(pointer) = self.pointer
            && self.drag_to(pointer)
        {
            refresh = true;
        }
        refresh
    }
}

#[derive(Clone)]
pub struct TranscriptUi {
    pub(super) studio: super::composition::Studio,
    pub(super) open_tools: Rc<RefCell<std::collections::HashSet<String>>>,
    pub(crate) inspect: Option<Rc<dyn Fn(String)>>,
    pub(crate) reuse_image: Option<Rc<dyn Fn(ui::ImageSelection)>>,
    pub(crate) video: Option<(crate::video::Selection, gpui::NativeView)>,
    pub(crate) previews: Rc<RefCell<ManagedImages>>,
    scroll: ScrollHandle,
    model: Rc<RefCell<Model>>,
    bottom_inset: std::cell::Cell<f32>,
    drawer_inline: std::cell::Cell<bool>,
    revealed: Rc<RefCell<std::collections::HashSet<SharedString>>>,
}

#[derive(Default)]
pub(crate) struct ManagedImages {
    pub images: HashMap<String, std::sync::Arc<gpui::Image>>,
    pub pending: Option<Intent>,
}

impl Default for TranscriptUi {
    fn default() -> Self {
        Self::new(ScrollHandle::new())
    }
}

impl TranscriptUi {
    pub fn new(scroll: ScrollHandle) -> Self {
        Self {
            inspect: None,
            reuse_image: None,
            video: None,
            studio: Default::default(),
            open_tools: Rc::default(),
            previews: Rc::default(),
            scroll,
            model: Rc::default(),
            bottom_inset: std::cell::Cell::new(0.),
            drawer_inline: std::cell::Cell::new(false),
            revealed: Rc::default(),
        }
    }

    pub(crate) fn revealed(&self) -> Rc<RefCell<std::collections::HashSet<SharedString>>> {
        self.revealed.clone()
    }

    pub(crate) fn reset_reading(&self) {
        self.studio.clear();
        self.open_tools.borrow_mut().clear();
    }

    pub(crate) fn dismiss_workspace(&self) {
        self.studio.dismiss();
    }

    pub(crate) fn begin(
        &self,
        revision: Option<u64>,
        session_id: Option<&str>,
        directory: Option<&str>,
        has_artifact: bool,
        submit: Option<Rc<dyn Fn(Intent)>>,
        selection: u32,
    ) {
        let mut model = self.model.borrow_mut();
        model.revision = revision;
        model.session_id = session_id.map(str::to_owned);
        model.directory = directory.map(str::to_owned);
        model.has_artifact = has_artifact;
        model.submit = submit;
        model.selection = selection;
    }

    pub(crate) fn show_drawer_inline(&self, inline: bool) {
        self.drawer_inline.set(inline);
    }

    pub(crate) fn drawer_floats(&self) -> bool {
        !self.drawer_inline.get()
    }

    pub(crate) fn inset_next_bottom(&self, inset: f32) {
        self.bottom_inset.set(inset);
    }

    pub(crate) fn take_bottom_inset(&self) -> f32 {
        self.bottom_inset.replace(0.)
    }

    pub(crate) fn scroll(&self) -> &ScrollHandle {
        &self.scroll
    }

    pub fn selected_markdown(&self) -> Option<String> {
        self.model.borrow().selected_markdown()
    }

    #[cfg(feature = "visual-fixture")]
    pub(crate) fn rendered_prompt(&self, id: &str) -> Vec<String> {
        let model = self.model.borrow();
        let prefix = format!("{id}/");
        let mut segments: Vec<_> = model
            .segments
            .values()
            .filter(|segment| segment.group.starts_with(&prefix))
            .collect();
        segments.sort_by_key(|segment| segment.ordinal);
        segments
            .into_iter()
            .map(|segment| segment.text.to_string())
            .collect()
    }

    pub fn select_all(&self) {
        self.model.borrow_mut().select_all();
    }

    pub fn copy_selection(&self, cx: &mut App) -> bool {
        let Some(text) = self.selected_markdown() else {
            return false;
        };
        self.copy(text, cx);
        true
    }

    pub(crate) fn copy(&self, text: String, cx: &mut App) {
        cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
        let copied = cx
            .read_from_clipboard()
            .is_some_and(|item| item.text().as_deref() == Some(text.as_str()));
        self.notify(
            cx,
            if copied {
                "Copied".into()
            } else {
                "Copy failed: the clipboard did not accept the text".into()
            },
            !copied,
        );
    }

    fn link_present(
        &self,
        key: &SharedString,
        text: &SharedString,
        target: &LinkTarget,
        cx: &mut App,
    ) -> bool {
        let Some(name) = target.bare_name() else {
            return true;
        };
        let slot = (key.clone(), name.to_owned());
        let (directory, previous) = {
            let mut model = self.model.borrow_mut();
            let directory = model.directory.clone();
            let previous = match model.linked_files.get(&slot) {
                Some(file) if file.text == *text && file.directory == directory => {
                    return file.present;
                }
                Some(file) => file.directory == directory && file.present,
                None => false,
            };
            model.linked_files.insert(
                slot.clone(),
                LinkedFile {
                    text: text.clone(),
                    directory: directory.clone(),
                    present: previous,
                },
            );
            (directory, previous)
        };
        let model = self.model.clone();
        let target = target.clone();
        let text = text.clone();
        cx.spawn(async move |cx| {
            let checked_in = directory.clone();
            let present = cx
                .background_executor()
                .spawn(async move { target.present_in(checked_in.as_deref()) })
                .await;
            cx.update(|cx| {
                let changed = model
                    .borrow_mut()
                    .linked_files
                    .get_mut(&slot)
                    .filter(|file| file.text == text && file.directory == directory)
                    .is_some_and(|file| std::mem::replace(&mut file.present, present) != present);
                if changed {
                    cx.refresh_windows();
                }
            });
        })
        .detach();
        previous
    }

    pub(crate) fn notify(&self, cx: &mut App, text: String, error: bool) {
        let sequence = {
            let mut model = self.model.borrow_mut();
            model.feedback = Some(Feedback { text, error });
            model.feedback_sequence = model.feedback_sequence.wrapping_add(1);
            model.feedback_sequence
        };
        if let Some(view) = self.model.borrow().view {
            cx.notify(view);
        }
        let model = self.model.clone();
        cx.spawn(async move |cx| {
            cx.background_executor().timer(FEEDBACK_LIFETIME).await;
            cx.update(|cx| {
                let mut model = model.borrow_mut();
                if model.feedback_sequence == sequence {
                    model.feedback = None;
                    if let Some(view) = model.view {
                        cx.notify(view);
                    }
                }
            });
        })
        .detach();
    }

    pub(crate) fn feedback(&self) -> Option<(String, bool)> {
        self.model
            .borrow()
            .feedback
            .as_ref()
            .map(|feedback| (feedback.text.clone(), feedback.error))
    }

    pub(crate) fn step_back(&self) -> bool {
        let (step_back, submit) = {
            let model = self.model.borrow();
            (model.has_artifact, model.submit.clone())
        };
        if step_back && let Some(submit) = submit {
            submit(Intent::Artifact(crate::artifact::Command::StepBack));
            return true;
        }
        false
    }

    pub fn observe(&self, state: &ui::State) {
        let mut model = self.model.borrow_mut();
        if model
            .pending_edit
            .as_ref()
            .is_some_and(|(revision, session_id, _)| {
                state.connection.revision() != Some(*revision)
                    || state
                        .chat
                        .session
                        .as_ref()
                        .is_none_or(|row| &row.id != session_id)
            })
        {
            model.pending_edit = None;
        }
        let Some(withdrawal) = model.withdrawal.as_mut() else {
            return;
        };
        let Some((items, _)) =
            crate::view::displayable_at(&state.chat.pending_inputs, &state.connection)
        else {
            return;
        };
        let busy = state.chat.pending_input_busy;
        withdrawal.seen_busy |= busy;
        let queued = items.iter().any(|item| item.id == withdrawal.message_id);
        if !queued {
            model.withdrawal = None;
        } else if withdrawal.seen_busy && !busy {
            let withdrawal = model.withdrawal.take().expect("withdrawal");
            model.still_queued = Some(withdrawal.message_id);
        }
    }

    pub fn take_pending_edit(&self) -> Option<ui::PendingInput> {
        self.model
            .borrow_mut()
            .pending_edit
            .take()
            .map(|(_, _, item)| item)
    }
}

pub(crate) struct Scope {
    ui: TranscriptUi,
    key: SharedString,
    group: SharedString,
    markdown: SharedString,
    cell: Option<(usize, usize)>,
}

#[derive(Clone)]
pub(crate) struct Scoper {
    ui: TranscriptUi,
    prefix: SharedString,
}

impl Scoper {
    pub(crate) fn new(ui: &TranscriptUi, prefix: impl Into<SharedString>) -> Self {
        Self {
            ui: ui.clone(),
            prefix: prefix.into(),
        }
    }

    pub(crate) fn nested(&self, local: &str) -> Self {
        Self {
            ui: self.ui.clone(),
            prefix: format!("{}/{local}", self.prefix).into(),
        }
    }

    pub(crate) fn scope(
        &self,
        local: &str,
        group: &str,
        markdown: impl Into<SharedString>,
        cell: Option<(usize, usize)>,
    ) -> Scope {
        Scope {
            ui: self.ui.clone(),
            key: format!("{}/{local}", self.prefix).into(),
            group: format!("{}/{group}", self.prefix).into(),
            markdown: markdown.into(),
            cell,
        }
    }
}

pub(crate) fn tracker(ui: &TranscriptUi) -> impl IntoElement {
    let model = ui.model.clone();
    let scroll = ui.scroll.clone();
    gpui::canvas(
        |_, _, _| (),
        move |_, (), window, cx| {
            let view = window.current_view();
            model.borrow_mut().view = Some(view);
            if model.borrow_mut().finish_frame() {
                cx.defer(move |cx| cx.notify(view));
            }
            let moves = model.clone();
            let viewport = scroll.clone();
            window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                if phase != DispatchPhase::Capture {
                    return;
                }
                let mut state = moves.borrow_mut();
                if !state.dragging {
                    return;
                }
                if event.pressed_button != Some(MouseButton::Left) {
                    state.dragging = false;
                    return;
                }
                state.pointer = Some(event.position);
                let changed = state.drag_to(event.position);
                let scrolls =
                    edge_velocity(viewport.bounds(), event.position.y) != 0. && !state.autoscroll;
                state.autoscroll |= scrolls;
                drop(state);
                if scrolls {
                    spawn_autoscroll(moves.clone(), viewport.clone(), window.window_handle(), cx);
                }
                if changed {
                    window.refresh();
                }
            });
            let releases = model.clone();
            window.on_mouse_event(move |_: &MouseUpEvent, phase, _, _| {
                if phase == DispatchPhase::Capture {
                    releases.borrow_mut().dragging = false;
                }
            });
        },
    )
    .absolute()
    .size_0()
}

fn spawn_autoscroll(
    model: Rc<RefCell<Model>>,
    scroll: ScrollHandle,
    handle: AnyWindowHandle,
    cx: &mut App,
) {
    cx.spawn(async move |cx| {
        loop {
            cx.background_executor().timer(AUTOSCROLL_TICK).await;
            let keep = cx
                .update_window(handle, |_, window, _| {
                    let mut state = model.borrow_mut();
                    let Some(pointer) = state.pointer.filter(|_| state.dragging) else {
                        state.autoscroll = false;
                        return false;
                    };
                    let velocity = edge_velocity(scroll.bounds(), pointer.y);
                    if velocity == 0. {
                        state.autoscroll = false;
                        return false;
                    }
                    let mut offset = scroll.offset();
                    let limit = f32::from(scroll.max_offset().y);
                    let next = px((f32::from(offset.y) - velocity).clamp(-limit, 0.));
                    if next == offset.y {
                        state.autoscroll = false;
                        return false;
                    }
                    offset.y = next;
                    scroll.set_offset(offset);
                    window.refresh();
                    true
                })
                .unwrap_or(false);
            if !keep {
                break;
            }
        }
    })
    .detach();
}

fn check_openable(path: &std::path::Path) -> Result<std::path::PathBuf, String> {
    let canonical = std::fs::canonicalize(path).map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            format!("File not found: {}", path.display())
        } else {
            format!("Cannot open {}: {error}", path.display())
        }
    })?;
    let metadata = std::fs::metadata(&canonical)
        .map_err(|error| format!("Cannot open {}: {error}", canonical.display()))?;
    let extension = canonical
        .extension()
        .and_then(|extension| extension.to_str())
        .map(str::to_ascii_lowercase);
    if extension
        .as_deref()
        .is_some_and(|extension| LAUNCHABLE_EXTENSIONS.contains(&extension))
    {
        return Err(format!(
            "Not opened: {} can run code. Open it from Finder.",
            canonical.display()
        ));
    }
    #[cfg(unix)]
    if metadata.is_file()
        && std::os::unix::fs::PermissionsExt::mode(&metadata.permissions()) & 0o111 != 0
    {
        return Err(format!(
            "Not opened: {} is executable and is never launched from the transcript.",
            canonical.display()
        ));
    }
    Ok(canonical)
}

fn first_line_bounds(
    layout: &TextLayout,
    text: &str,
    range: Range<usize>,
) -> Option<Bounds<Pixels>> {
    let second = range.start + text.get(range.start..)?.chars().next()?.len_utf8();
    let start = layout.position_for_index(range.start)?;
    let inside = layout.position_for_index(second)?;
    let end = layout.position_for_index(range.end)?;
    let left = if start.y == inside.y {
        start.x
    } else {
        layout.bounds().left()
    };
    let right = if end.y == inside.y {
        end.x
    } else {
        layout.bounds().right()
    };
    Some(Bounds::new(
        gpui::point(left, inside.y),
        gpui::size(right - left, layout.line_height()),
    ))
}

pub(crate) fn open_link(ui: &TranscriptUi, target: &LinkTarget, cx: &mut App) {
    let (revision, session_id, directory, submit) = {
        let model = ui.model.borrow();
        (
            model.revision,
            model.session_id.clone(),
            model.directory.clone(),
            model.submit.clone(),
        )
    };
    if let LinkTarget::File { path, line, .. } = target
        && crate::artifact::is_managed_artifact_link(path, *line, directory.as_deref())
    {
        if let (Some(revision), Some(session_id), Some(submit)) = (revision, session_id, submit) {
            submit(Intent::Artifact(crate::artifact::Command::Open {
                revision,
                session_id,
                path: path.clone(),
            }));
        } else {
            ui.notify(
                cx,
                "Connect to a Session to inspect this artifact.".to_owned(),
                true,
            );
        }
        return;
    }
    match crate::view::resolve_link(target, directory.as_deref()) {
        ResolvedLink::ExternalUrl(url) => cx.open_url(&url),
        ResolvedLink::Unresolved(display) => ui.notify(
            cx,
            format!("Cannot open {display}: this Session has no working directory to resolve it."),
            true,
        ),
        ResolvedLink::LocalFile { path, .. } => {
            let ui = ui.clone();
            cx.spawn(async move |cx| {
                let checked = cx
                    .background_executor()
                    .spawn(async move { check_openable(&path) })
                    .await;
                cx.update(|cx| match checked {
                    Ok(path) => match url::Url::from_file_path(&path) {
                        Ok(url) => cx.open_url(url.as_str()),
                        Err(()) => ui.notify(
                            cx,
                            format!("Cannot open {}: not a valid file URL.", path.display()),
                            true,
                        ),
                    },
                    Err(message) => ui.notify(cx, message, true),
                });
            })
            .detach();
        }
    }
}

fn layered_highlights(
    text_len: usize,
    spans: &[(Range<usize>, Style)],
    selected: Option<&Range<usize>>,
    hovered: Option<&Range<usize>>,
    selection: u32,
) -> Vec<(Range<usize>, HighlightStyle)> {
    let mut points = vec![0, text_len];
    for (span, _) in spans {
        points.extend([span.start, span.end]);
    }
    for range in selected.into_iter().chain(hovered) {
        points.extend([range.start, range.end]);
    }
    points.retain(|point| *point <= text_len);
    points.sort_unstable();
    points.dedup();
    let mut out = Vec::new();
    for window in points.windows(2) {
        let (start, end) = (window[0], window[1]);
        let span = spans
            .get(spans.partition_point(|(span, _)| span.end <= start))
            .filter(|(span, _)| span.start <= start && end <= span.end);
        let covers =
            |range: Option<&Range<usize>>| range.is_some_and(|r| r.start <= start && end <= r.end);
        let (is_selected, is_hovered) = (covers(selected), covers(hovered));
        if span.is_none() && !is_selected && !is_hovered {
            continue;
        }
        let style = span.map(|(_, style)| *style).unwrap_or_default();
        out.push((
            start..end,
            HighlightStyle {
                color: style.color.map(|color| rgb(color).into()),
                font_weight: style.strong.then_some(gpui::FontWeight::SEMIBOLD),
                font_style: style.italic.then_some(gpui::FontStyle::Italic),
                underline: (style.link || is_hovered).then_some(gpui::UnderlineStyle {
                    thickness: px(if is_hovered { 2. } else { 1. }),
                    ..Default::default()
                }),
                strikethrough: style.struck.then_some(gpui::StrikethroughStyle {
                    thickness: px(1.),
                    ..Default::default()
                }),
                background_color: is_selected.then(|| rgba(selection).into()),
                ..Default::default()
            },
        ));
    }
    out
}

#[derive(IntoElement)]
pub(crate) struct TranscriptText {
    pub id: SharedString,
    pub text: SharedString,
    pub markdown: Vec<(Range<usize>, Style)>,
    pub links: Vec<Link>,
    pub scope: Option<Scope>,
}

impl RenderOnce for TranscriptText {
    fn render(mut self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let scoped = self.scope.is_some();
        let (ui, key, group, markdown, cell) = match self.scope {
            Some(scope) => (scope.ui, scope.key, scope.group, scope.markdown, scope.cell),
            None => (
                window
                    .use_keyed_state(self.id.clone(), cx, |_, _| TranscriptUi::default())
                    .read(cx)
                    .clone(),
                self.id.clone(),
                self.id.clone(),
                self.text.clone(),
                None,
            ),
        };
        let spans = &mut self.markdown;
        let text = &self.text;
        self.links.retain(|link| {
            let present = ui.link_present(&key, text, &link.target, cx);
            if !present {
                for (range, style) in spans.iter_mut() {
                    if range.start >= link.range.start && range.end <= link.range.end {
                        style.link = false;
                    }
                }
            }
            present
        });
        let focus = window
            .use_keyed_state(format!("{key}-focus"), cx, |_, cx| cx.focus_handle())
            .read(cx)
            .clone();
        let (selected, hovered, selection) = {
            let model = ui.model.borrow();
            (
                model.highlight(&key),
                model
                    .hover
                    .as_ref()
                    .filter(|(hover_key, _)| *hover_key == key)
                    .map(|(_, range)| range.clone()),
                model.selection,
            )
        };
        let link_targets = self
            .links
            .iter()
            .filter_map(|link| {
                let label = link.label(&self.text)?;
                let id = format!(
                    "{key}-link-{}-{}",
                    link.range.start,
                    link.target.display_key()
                );
                let handle = window
                    .use_keyed_state(id.clone(), cx, |_, cx| cx.focus_handle().tab_stop(true));
                Some((id, handle.read(cx).clone(), label.to_owned(), link))
            })
            .collect::<Vec<_>>();
        let focused_link = link_targets
            .iter()
            .find(|(_, handle, _, _)| handle.is_focused(window))
            .map(|(_, _, _, link)| link.range.clone());
        let selected = focused_link.or(selected);
        let spans = if self.markdown.is_empty() && !self.text.is_empty() {
            vec![(0..self.text.len(), Style::default())]
        } else {
            self.markdown.clone()
        };
        let text = StyledText::new(self.text.clone())
            .with_highlights(layered_highlights(
                self.text.len(),
                &spans,
                selected.as_ref(),
                hovered.as_ref(),
                selection,
            ))
            .with_font_family_overrides(
                self.markdown
                    .iter()
                    .filter(|(_, style)| style.monospace)
                    .map(|(range, _)| (range.clone(), SharedString::from("JetBrains Mono"))),
            );
        let layout = text.layout().clone();
        let keyboard_links = {
            let ui = ui.clone();
            let layout = layout.clone();
            let content = self.text.clone();
            let targets = link_targets
                .into_iter()
                .map(|(id, focus, label, link)| {
                    (id, focus, label, link.range.clone(), link.target.clone())
                })
                .collect::<Vec<_>>();
            gpui::canvas(
                move |_, window, cx| {
                    targets
                        .into_iter()
                        .filter_map(|(id, focus, label, range, target)| {
                            let bounds = first_line_bounds(&layout, &content, range)?;
                            let ui = ui.clone();
                            let (pressed_ui, pressed_target) = (ui.clone(), target.clone());
                            let mut node = div()
                                .id(id)
                                .debug_selector(|| "transcript-link".into())
                                .w(bounds.size.width)
                                .h(bounds.size.height)
                                .track_focus(&focus)
                                .role(Role::Link)
                                .aria_label(label)
                                .on_a11y_action(gpui::AccessibleAction::Click, move |_, _, cx| {
                                    open_link(&pressed_ui, &pressed_target, cx);
                                })
                                .on_key_down(move |event, _, cx| {
                                    if event.keystroke.key == "enter"
                                        && !event.is_held
                                        && event.keystroke.modifiers == gpui::Modifiers::default()
                                    {
                                        open_link(&ui, &target, cx);
                                        cx.stop_propagation();
                                    }
                                })
                                .into_any_element();
                            node.prepaint_as_root(
                                bounds.origin,
                                bounds.size.map(gpui::AvailableSpace::Definite),
                                window,
                                cx,
                            );
                            Some(node)
                        })
                        .collect::<Vec<_>>()
                },
                |_, nodes, window, cx| {
                    for mut node in nodes {
                        node.paint(window, cx);
                    }
                },
            )
            .absolute()
            .size_0()
        };
        let links = self.links;
        let segment_text = self.text.clone();
        let registration = {
            let (ui, key, group, markdown, layout, text) = (
                ui.clone(),
                key.clone(),
                group.clone(),
                markdown.clone(),
                layout.clone(),
                self.text.clone(),
            );
            gpui::canvas(
                |_, _, _| (),
                move |_, (), _, _| {
                    let mut model = ui.model.borrow_mut();
                    let frame = model.frame;
                    model.register(
                        key,
                        Segment {
                            ordinal: 0,
                            frame,
                            text,
                            layout,
                            group,
                            markdown,
                            cell,
                        },
                    );
                },
            )
            .absolute()
            .size_0()
        };
        let link_at = {
            let layout = layout.clone();
            let links = links.clone();
            move |position: Point<Pixels>| -> Option<Link> {
                let index = layout.index_for_position(position).ok()?;
                links
                    .iter()
                    .find(|link| link.range.contains(&index))
                    .cloned()
            }
        };
        let pointer_over_link = hovered.is_some();
        div()
            .relative()
            .when(cell.is_some(), |cell| cell.min_w_0().max_w_full())
            .debug_selector(|| self.id.to_string())
            .id(self.id)
            .role(Role::Label)
            .aria_value(self.text.clone())
            .track_focus(&focus)
            .when(pointer_over_link, |element| element.cursor_pointer())
            .when(!pointer_over_link, |element| element.cursor_text())
            .child(text)
            .child(registration)
            .when(!scoped, |element| element.child(tracker(&ui)))
            .child(keyboard_links)
            .on_click({
                let ui = ui.clone();
                let link_at = link_at.clone();
                move |event, _, cx| {
                    let gpui::ClickEvent::Mouse(click) = event else {
                        return;
                    };
                    if event.modifiers() != gpui::Modifiers::default()
                        || !ui.model.borrow().collapsed()
                    {
                        return;
                    }
                    let (Some(pressed), Some(released)) =
                        (link_at(click.down.position), link_at(click.up.position))
                    else {
                        return;
                    };
                    if pressed == released {
                        open_link(&ui, &released.target, cx);
                        cx.stop_propagation();
                    }
                }
            })
            .on_mouse_down(MouseButton::Left, {
                let ui = ui.clone();
                let key = key.clone();
                let layout = layout.clone();
                let text = segment_text.clone();
                move |event, window, cx| {
                    let index = match layout.index_for_position(event.position) {
                        Ok(index) | Err(index) => index,
                    };
                    let index = text.floor_char_boundary(index.min(text.len()));
                    window.focus(&focus, cx);
                    ui.model.borrow_mut().begin(
                        key.clone(),
                        index,
                        event.click_count,
                        event.modifiers.shift,
                        event.position,
                    );
                    window.refresh();
                }
            })
            .on_mouse_move({
                let ui = ui.clone();
                let key = key.clone();
                move |event, window, _| {
                    let mut model = ui.model.borrow_mut();
                    if model.dragging {
                        return;
                    }
                    let next = link_at(event.position).map(|link| (key.clone(), link.range));
                    if model.hover != next {
                        model.hover = next;
                        drop(model);
                        window.refresh();
                    }
                }
            })
            .on_hover({
                let ui = ui.clone();
                let key = key.clone();
                move |hovered, window, _| {
                    let mut model = ui.model.borrow_mut();
                    if !*hovered
                        && model
                            .hover
                            .as_ref()
                            .is_some_and(|(hover_key, _)| *hover_key == key)
                    {
                        model.hover = None;
                        drop(model);
                        window.refresh();
                    }
                }
            })
            .on_key_down(move |event, window, cx| {
                let modifiers = event.keystroke.modifiers;
                if event.keystroke.key == "escape" && modifiers == gpui::Modifiers::default() {
                    if ui.step_back() {
                        window.refresh();
                        cx.stop_propagation();
                    }
                    return;
                }
                if !modifiers.platform || modifiers.control || modifiers.alt || modifiers.shift {
                    return;
                }
                match event.keystroke.key.as_str() {
                    "a" => ui.select_all(),
                    "c" => {
                        if !ui.copy_selection(cx) {
                            return;
                        }
                    }
                    _ => return,
                }
                window.refresh();
                cx.stop_propagation();
            })
    }
}

pub(crate) fn copy_button(
    ui: &TranscriptUi,
    message_id: &str,
    markdown: String,
    palette: crate::presentation::ShellPalette,
) -> Option<AnyElement> {
    if markdown.trim().is_empty() {
        return None;
    }
    let ui = ui.clone();
    Some(
        message_icon(
            format!("message-copy-{message_id}"),
            Icon::Copy,
            "Copy message",
            palette,
            Rc::new(move |cx| ui.copy(markdown.clone(), cx)),
        )
        .into_any_element(),
    )
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Queued {
    Undo,
    Edit,
}

pub(crate) fn queued_actions(
    state: &ui::State,
    ui: &TranscriptUi,
    submit: &Rc<dyn Fn(Intent)>,
    (prefix, message_id): (&str, &str),
    offered: &[Queued],
    palette: crate::presentation::ShellPalette,
) -> Vec<AnyElement> {
    let (withdrawing, still_queued) = {
        let model = ui.model.borrow();
        (
            model
                .withdrawal
                .as_ref()
                .is_some_and(|withdrawal| withdrawal.message_id == message_id),
            model.still_queued.as_deref() == Some(message_id),
        )
    };
    let note = |text: &'static str| {
        div()
            .id(format!("{prefix}-note-{message_id}"))
            .text_size(px(crate::presentation::tokens::METADATA.size))
            .text_color(rgb(palette.secondary_ink))
            .role(Role::Status)
            .child(text)
            .into_any_element()
    };
    if withdrawing {
        return vec![note("Withdrawing…")];
    }
    let queued = crate::view::displayable_at(&state.chat.pending_inputs, &state.connection)
        .and_then(|(items, revision)| {
            items
                .iter()
                .find(|item| item.id == message_id)
                .zip(revision)
        });
    let session = state.chat.session.as_ref().map(|row| row.id.clone());
    let (Some((item, revision)), Some(session_id), false) =
        (queued, session, state.chat.pending_input_busy)
    else {
        return Vec::new();
    };
    let mut actions: Vec<AnyElement> = offered
        .iter()
        .filter(|kind| **kind != Queued::Edit || item.edit_revision.is_some())
        .map(|kind| match kind {
            Queued::Undo => ("undo", Icon::Undo, "Undo queued message", false),
            Queued::Edit => ("edit", Icon::Edit, "Edit queued message", true),
        })
        .map(|(name, glyph, label, edit)| {
            let (ui, submit) = (ui.clone(), submit.clone());
            let (session_id, message_id, item) =
                (session_id.clone(), item.id.clone(), item.clone());
            message_icon(
                format!("{prefix}-{name}-{message_id}"),
                glyph,
                label,
                palette,
                Rc::new(move |cx| {
                    let mut model = ui.model.borrow_mut();
                    if edit {
                        model.pending_edit = Some((revision, session_id.clone(), item.clone()));
                        if let Some(view) = model.view {
                            cx.notify(view);
                        }
                        return;
                    }
                    model.withdrawal = Some(Withdrawal {
                        message_id: message_id.clone(),
                        seen_busy: false,
                    });
                    model.still_queued = None;
                    drop(model);
                    submit(Intent::ChangePendingInput {
                        revision,
                        session_id: session_id.clone(),
                        message_id: message_id.clone(),
                        action: PendingInputAction::Remove,
                    });
                    if let Some(view) = ui.model.borrow().view {
                        cx.notify(view);
                    }
                }),
            )
            .into_any_element()
        })
        .collect();
    if still_queued {
        actions.push(note("The message is still queued and was not withdrawn."));
    }
    actions
}

fn message_icon(
    id: String,
    glyph: Icon,
    label: &'static str,
    palette: crate::presentation::ShellPalette,
    activate: Rc<dyn Fn(&mut App)>,
) -> gpui::Stateful<gpui::Div> {
    super::action_button_with_context(
        id,
        icons::icon(
            glyph,
            crate::presentation::tokens::ICON_ROW,
            palette.tertiary_ink,
        ),
        label.to_owned(),
        None,
        activate,
    )
    .flex()
    .flex_none()
    .items_center()
    .justify_center()
    .size(px(crate::presentation::tokens::CONTROL_DENSE))
    .p_0()
    .rounded(px(crate::presentation::tokens::RADIUS_CONTROL))
    .hover(move |style| style.bg(rgb(palette.hover)))
    .tooltip(icons::hint(label, palette))
}

pub(crate) fn feedback_view(
    ui: &TranscriptUi,
    palette: crate::presentation::ShellPalette,
) -> Option<AnyElement> {
    let (text, error) = ui.feedback()?;
    Some(
        div()
            .id("transcript-feedback")
            .debug_selector(|| "transcript-feedback".into())
            .role(Role::Status)
            .aria_label(text.clone())
            .absolute()
            .bottom_2()
            .left_0()
            .right_0()
            .flex()
            .justify_center()
            .child(
                div()
                    .px_3()
                    .py_1()
                    .rounded(px(6.))
                    .bg(rgb(palette.sheet))
                    .shadow(super::desk::lifted(palette))
                    .border_1()
                    .border_color(rgb(if error {
                        palette.danger_graphic
                    } else {
                        palette.subtle
                    }))
                    .text_color(rgb(palette.ink))
                    .child(text),
            )
            .into_any_element(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[gpui::test]
    fn stream_performance_drag_at_scroll_limit_releases_timer(cx: &mut gpui::TestAppContext) {
        let model = Rc::new(RefCell::new(Model {
            dragging: true,
            autoscroll: true,
            pointer: Some(gpui::point(px(1.), px(-10.))),
            ..Default::default()
        }));
        let window = cx.add_window(|window, cx| {
            spawn_autoscroll(
                model.clone(),
                ScrollHandle::new(),
                window.window_handle(),
                cx,
            );
            gpui::Empty
        });
        cx.run_until_parked();
        cx.executor()
            .advance_clock(AUTOSCROLL_TICK + Duration::from_millis(2));
        cx.run_until_parked();
        assert!(!model.borrow().autoscroll);
        assert!(model.borrow().dragging);
        window
            .update(cx, |_, window, _| window.remove_window())
            .unwrap();
    }

    #[gpui::test]
    fn a_bare_file_link_is_checked_once_per_message_off_the_draw(cx: &mut gpui::TestAppContext) {
        let folder =
            std::env::temp_dir().join(format!("ycoding-link-cache-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("note.md"), "note").unwrap();
        let ui = TranscriptUi::default();
        ui.model.borrow_mut().directory = folder.to_str().map(str::to_owned);
        let target = LinkTarget::File {
            path: "note.md".into(),
            line: None,
            column: None,
        };
        let key = SharedString::from("part");
        let check = |cx: &mut gpui::TestAppContext, text: &'static str| {
            cx.update(|cx| ui.link_present(&key, &text.into(), &target, cx))
        };

        assert!(!check(cx, "see note.md"));
        cx.run_until_parked();
        assert!(check(cx, "see note.md"));
        std::fs::remove_file(folder.join("note.md")).unwrap();
        cx.run_until_parked();
        assert!(check(cx, "see note.md"));
        check(cx, "see note.md again");
        cx.run_until_parked();
        assert!(!check(cx, "see note.md again"));
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn word_range_groups_alphanumerics_whitespace_and_punctuation() {
        let text = "let café_1 = (x);";
        assert_eq!(&text[word_range(text, 5)], "café_1");
        assert_eq!(&text[word_range(text, 3)], " ");
        assert_eq!(&text[word_range(text, 11)], " ");
        assert_eq!(&text[word_range(text, 12)], "=");
        assert_eq!(&text[word_range(text, text.len())], ");");
        assert_eq!(word_range("", 0), 0..0);
    }

    #[test]
    fn line_range_stops_at_hard_newlines() {
        let text = "one\ntwo words\n\nfour";
        assert_eq!(&text[line_range(text, 5)], "two words");
        assert_eq!(line_range(text, 14), 14..14);
        assert_eq!(&text[line_range(text, 19)], "four");
    }

    #[test]
    fn edge_velocity_points_toward_the_edge_and_grows_beyond_it() {
        let viewport = Bounds::new(
            gpui::point(px(0.), px(100.)),
            gpui::size(px(400.), px(300.)),
        );
        assert_eq!(edge_velocity(viewport, px(250.)), 0.);
        assert!(edge_velocity(viewport, px(110.)) < 0.);
        assert!(edge_velocity(viewport, px(390.)) > 0.);
        assert!(edge_velocity(viewport, px(60.)) < edge_velocity(viewport, px(110.)));
        assert!(edge_velocity(viewport, px(450.)) > edge_velocity(viewport, px(390.)));
    }

    #[gpui::test]
    fn transcript_text_exposes_label_role_for_assistive_technology(cx: &mut gpui::TestAppContext) {
        struct Probe {
            text: SharedString,
            role: Rc<RefCell<Option<Role>>>,
        }
        impl Render for Probe {
            fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let element = TranscriptText {
                    id: "transcript-msg-0".into(),
                    text: self.text.clone(),
                    markdown: Vec::new(),
                    links: Vec::new(),
                    scope: None,
                }
                .render(window, cx)
                .into_element();
                *self.role.borrow_mut() = element.a11y_role();
                element
            }
        }
        let role = Rc::new(RefCell::new(None));
        let observed = role.clone();
        let window = cx.add_window(move |_, _| Probe {
            text: "Reply with five words.".into(),
            role: observed,
        });
        cx.update_window(window.into(), |_, window, cx| window.draw(cx).clear(cx))
            .unwrap();
        assert_eq!(*role.borrow(), Some(Role::Label));
        window
            .update(cx, |probe, _, cx| {
                probe.text = "Reply with five words. Updated.".into();
                cx.notify();
            })
            .unwrap();
        cx.update_window(window.into(), |_, window, cx| window.draw(cx).clear(cx))
            .unwrap();
        assert_eq!(*role.borrow(), Some(Role::Label));
        window
            .update(cx, |_, window, _| window.remove_window())
            .unwrap();
    }
}
