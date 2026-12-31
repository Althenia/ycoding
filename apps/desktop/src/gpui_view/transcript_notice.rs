use std::{
    cell::{Cell, OnceCell, RefCell},
    collections::{BTreeMap, HashMap},
};

use gpui::{FocusHandle, Pixels, ScrollHandle};

use super::*;
use ui::TranscriptNotice;
use ycoding_client::recall;

pub(super) fn window_floor(messages: &[ui::Message], has_older_history: bool) -> Option<f64> {
    messages
        .iter()
        .find(|message| has_older_history && message.created > 0)
        .map(|message| message.created as f64)
}

pub(super) type Slot = Rc<Group>;

pub(super) struct Group {
    notices: Vec<TranscriptNotice>,
    places: OnceCell<HashMap<SharedString, usize>>,
}

impl std::ops::Deref for Group {
    type Target = [TranscriptNotice];

    fn deref(&self) -> &Self::Target {
        &self.notices
    }
}

impl Group {
    fn places(&self, scope: &str) -> &HashMap<SharedString, usize> {
        self.places.get_or_init(|| {
            self.notices
                .iter()
                .enumerate()
                .filter_map(|(index, notice)| Some((row_key(scope, notice)?, index)))
                .collect()
        })
    }
}

fn row_key(scope: &str, notice: &TranscriptNotice) -> Option<SharedString> {
    let (kind, id) = match notice {
        TranscriptNotice::Recall(record) => ("recall", record["id"].as_str()?),
        TranscriptNotice::Lifecycle(step) => ("lifecycle", step.id.as_str()),
    };
    Some(format!("{kind}-{scope}-{id}").into())
}

#[derive(PartialEq)]
struct Placement {
    session: String,
    list: u64,
    floor: Option<u64>,
    created: Vec<u64>,
}

type Placed = (Placement, Vec<TranscriptNotice>, Rc<[Slot]>);

thread_local! {
    static PLACED: RefCell<Option<Placed>> = const { RefCell::new(None) };
}

#[cfg(test)]
thread_local! {
    static PLACEMENTS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static BUILT: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

pub(super) fn slots(
    session: &str,
    list: u64,
    messages: &[ui::Message],
    records: &[TranscriptNotice],
    floor: Option<f64>,
) -> Rc<[Slot]> {
    let placement = Placement {
        session: session.into(),
        list,
        floor: floor.map(f64::to_bits),
        created: messages.iter().map(|message| message.created).collect(),
    };
    UNREAD.set(true);
    SHOWN.with_borrow_mut(|shown| session.clone_into(shown));
    ANCHOR.with_borrow_mut(|anchor| {
        if let Some(held) = anchor {
            if held.session != session || held.list != list && held.waited {
                *anchor = None;
            } else {
                held.waited = held.list != list;
            }
        }
    });
    PLACED.with_borrow_mut(|placed| {
        if let Some((held, placed_records, slots)) = placed
            && *held == placement
            && placed_records == records
        {
            return slots.clone();
        }
        #[cfg(test)]
        PLACEMENTS.set(PLACEMENTS.get() + 1);
        let slots: Rc<[Slot]> = placements_with_floor(messages, records, floor)
            .into_iter()
            .map(|slot| {
                Rc::new(Group {
                    notices: slot.into_iter().cloned().collect(),
                    places: OnceCell::new(),
                })
            })
            .collect();
        *placed = Some((placement, records.to_vec(), slots.clone()));
        slots
    })
}

pub(super) fn placements_with_floor<'a>(
    messages: &[ui::Message],
    records: &'a [TranscriptNotice],
    floor: Option<f64>,
) -> Vec<Vec<&'a TranscriptNotice>> {
    let mut rows = vec![Vec::new(); messages.len() + 1];
    let split = records.partition_point(|record| matches!(record, TranscriptNotice::Recall(_)));
    let (recall, lifecycle) = records.split_at(split);
    let mut records = [recall, lifecycle]
        .into_iter()
        .flat_map(|kind| {
            kind.iter()
                .rev()
                .filter_map(|record| {
                    let (created, id) = match record {
                        TranscriptNotice::Recall(record)
                            if record["data"]["outcome"] != "restored"
                                && (record["data"]["outcome"] != "abstained"
                                    || record["cue"].is_object()) =>
                        {
                            (record["created"].as_f64()?, record["id"].as_str()?)
                        }
                        TranscriptNotice::Recall(_) => return None,
                        TranscriptNotice::Lifecycle(step) => (step.created, step.id.as_str()),
                    };
                    Some((created, id, record))
                })
                .take_while(|(created, _, _)| floor.is_none_or(|min| *created >= min))
        })
        .collect::<Vec<_>>();
    records.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.cmp(b.1)));
    let mut next = 0;
    for (created, _, record) in records {
        while messages
            .get(next)
            .is_some_and(|message| message.created as f64 <= created)
        {
            next += 1;
        }
        rows[next].push(record);
    }
    rows
}

#[derive(Default)]
struct Kept {
    open: bool,
    withheld: bool,
    height: Option<Pixels>,
}

struct Anchor {
    session: String,
    key: SharedString,
    message: Option<SharedString>,
    y: Pixels,
    list: u64,
    at_end: bool,
    waited: bool,
}

thread_local! {
    static KEPT: RefCell<HashMap<SharedString, Kept>> = RefCell::default();
    static COLLAPSED: Cell<Option<Pixels>> = const { Cell::new(None) };
    static FOCUS: RefCell<HashMap<SharedString, FocusHandle>> = RefCell::default();
    static FOCUSED: RefCell<Option<SharedString>> = const { RefCell::new(None) };
    static ANCHOR: RefCell<Option<Anchor>> = const { RefCell::new(None) };
    static UNREAD: Cell<bool> = const { Cell::new(false) };
    static SHOWN: RefCell<String> = const { RefCell::new(String::new()) };
}

fn scroll_by(scroll: &ScrollHandle, delta: Pixels) {
    let offset = scroll.offset();
    scroll.set_offset(gpui::point(offset.x, offset.y - delta));
}

/// Where the reader of `session` is: `Some(None)` at the newest rows, `None` when it is unknown.
pub(crate) fn reading(session: &str) -> Option<Option<String>> {
    ANCHOR.with_borrow(|anchor| {
        let held = anchor.as_ref().filter(|held| held.session == session)?;
        if held.at_end {
            return Some(None);
        }
        held.message
            .as_ref()
            .map(|message| Some(message.to_string()))
    })
}

/// Tells one set of loaded rows and receipts from the next.
pub(super) fn window(state: &ui::State, list: u64) -> u64 {
    let changes = state
        .chat
        .transcript_pages
        .as_ref()
        .map_or(0, |history| history.prepend);
    list ^ changes.rotate_left(32)
}

/// Keeps the first row on screen where it is when rows or receipts around it come or go. Returns whether it scrolled.
fn anchor_row(
    key: &SharedString,
    message: Option<&SharedString>,
    bounds: gpui::Bounds<Pixels>,
    mask: gpui::Bounds<Pixels>,
    list: u64,
    scroll: &ScrollHandle,
) -> bool {
    ANCHOR.with_borrow_mut(|anchor| {
        if let Some(held) = anchor
            && held.list != list
        {
            if held.key != *key {
                return false;
            }
            held.list = list;
            held.waited = false;
            UNREAD.set(false);
            let delta = bounds.top() - mask.top() - held.y;
            if held.at_end && (scroll.offset().y < px(0.) || delta <= px(0.)) {
                scroll.scroll_to_bottom();
            } else {
                scroll_by(scroll, delta);
            }
            return delta != px(0.);
        }
        if bounds.bottom() > mask.top() && bounds.top() < mask.bottom() && UNREAD.replace(false) {
            *anchor = Some(Anchor {
                session: SHOWN.with_borrow(Clone::clone),
                key: key.clone(),
                message: message.cloned(),
                y: bounds.top() - mask.top(),
                list,
                at_end: -scroll.offset().y >= scroll.max_offset().y - px(1.),
                waited: false,
            });
        }
        false
    })
}

/// Lets a message row hold the reading position; it covers a positioned parent.
pub(super) fn anchor_probe(
    key: String,
    message: Option<&str>,
    list: u64,
    scroll: &ScrollHandle,
) -> impl IntoElement {
    let (key, scroll) = (SharedString::from(key), scroll.clone());
    let message = message.map(|message| SharedString::from(message.to_owned()));
    gpui::canvas(
        move |bounds, window, cx| {
            if anchor_row(
                &key,
                message.as_ref(),
                bounds,
                window.content_mask().bounds,
                list,
                &scroll,
            ) {
                let view = window.current_view();
                cx.defer(move |cx| cx.notify(view));
            }
        },
        |_, (), _, _| {},
    )
    .absolute()
    .inset_0()
}

fn row_top(taller: &BTreeMap<usize, Pixels>, index: usize, collapsed: Pixels) -> Pixels {
    taller
        .range(..index)
        .fold(collapsed * index as f32, |top, (_, height)| {
            top + (*height - collapsed)
        })
}

/// One message's receipts. Only the rows near the visible area, the ends and the focused row's neighbours are built.
pub(super) struct Stack {
    scope: SharedString,
    notices: Slot,
    scroll: ScrollHandle,
    list: u64,
}

impl Stack {
    pub(super) fn new(
        scope: &str,
        notices: Slot,
        scroll: &ScrollHandle,
        list: u64,
    ) -> Option<Self> {
        (!notices.is_empty()).then(|| Self {
            scope: scope.to_owned().into(),
            notices,
            scroll: scroll.clone(),
            list,
        })
    }
}

impl gpui::Element for Stack {
    type RequestLayoutState = BTreeMap<usize, Pixels>;
    type PrepaintState = Vec<gpui::AnyElement>;

    fn id(&self) -> Option<gpui::ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&gpui::GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (gpui::LayoutId, Self::RequestLayoutState) {
        let places = self.notices.places(&self.scope);
        let taller = KEPT.with_borrow(|kept| {
            kept.iter()
                .filter(|(_, kept)| kept.open)
                .filter_map(|(key, kept)| Some((*places.get(key)?, kept.height?)))
                .collect::<BTreeMap<_, _>>()
        });
        let collapsed = COLLAPSED
            .get()
            .unwrap_or_else(|| window.line_height() + px(9.));
        let mut style = gpui::Style::default();
        style.size.width = gpui::relative(1.).into();
        style.size.height = row_top(&taller, self.notices.len(), collapsed).into();
        style.flex_shrink = 0.;
        (window.request_layout(style, [], cx), taller)
    }

    fn prepaint(
        &mut self,
        _: Option<&gpui::GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        bounds: gpui::Bounds<Pixels>,
        taller: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let mask = window.content_mask().bounds;
        let (from, to) = (
            mask.top() - mask.size.height,
            mask.bottom() + mask.size.height,
        );
        let collapsed = COLLAPSED
            .get()
            .unwrap_or_else(|| window.line_height() + px(9.));
        let top = |index: usize| bounds.top() + row_top(taller, index, collapsed);
        let places = self.notices.places(&self.scope);
        let count = self.notices.len();
        let mut changed = false;
        let (mut first, mut end) = (0, count);
        while first < end {
            let middle = (first + end) / 2;
            if top(middle + 1) > from {
                end = middle;
            } else {
                first = middle + 1;
            }
        }
        let mut wanted = vec![0, count - 1];
        wanted.extend(ANCHOR.with_borrow(|anchor| {
            anchor
                .as_ref()
                .and_then(|anchor| places.get(&anchor.key).copied())
        }));
        if let Some(index) =
            FOCUSED.with_borrow(|key| key.as_ref().and_then(|key| places.get(key).copied()))
        {
            wanted.extend([index.saturating_sub(1), index, (index + 1).min(count - 1)]);
        }
        let mut index = first;
        while index < count && top(index) < to {
            wanted.push(index);
            index += 1;
        }
        wanted.sort_unstable();
        wanted.dedup();
        let available = gpui::size(
            gpui::AvailableSpace::Definite(bounds.size.width),
            gpui::AvailableSpace::MinContent,
        );
        let mut built = Vec::new();
        for index in wanted {
            let Some(mut row) = self
                .notices
                .get(index)
                .and_then(|notice| Row::new(&self.scope, notice))
            else {
                continue;
            };
            #[cfg(test)]
            BUILT.set(BUILT.get() + 1);
            let key = row.key.clone();
            let handle = FOCUS.with_borrow_mut(|handles| {
                handles
                    .entry(key.clone())
                    .or_insert_with(|| cx.focus_handle().tab_stop(true))
                    .clone()
            });
            row.focus = Some(handle.clone());
            let at = top(index);
            let mut row = row.into_any_element();
            let height = row.layout_as_root(available, window, cx).height;
            row.prepaint_at(gpui::point(bounds.left(), at), window, cx);
            built.push(row);
            let open = KEPT.with_borrow_mut(|kept| {
                kept.get_mut(&key)
                    .filter(|kept| kept.open)
                    .map(|kept| {
                        changed |= kept.height.replace(height) != Some(height);
                    })
                    .is_some()
            });
            if !open {
                changed |= COLLAPSED.replace(Some(height)) != Some(height);
            }
            let visible = at >= mask.top() && at + height <= mask.bottom();
            if handle.is_focused(window) && FOCUSED.with_borrow(|held| held.as_ref() != Some(&key))
            {
                FOCUSED.set(Some(key.clone()));
                changed = true;
                if !visible {
                    ANCHOR.set(None);
                    scroll_by(
                        &self.scroll,
                        if at < mask.top() {
                            at - mask.top()
                        } else {
                            at + height - mask.bottom()
                        },
                    );
                }
            }
            if !handle.is_focused(window) && FOCUSED.with_borrow(|held| held.as_ref() == Some(&key))
            {
                FOCUSED.set(None);
            }
            changed |= anchor_row(
                &key,
                None,
                gpui::Bounds::new(
                    gpui::point(bounds.left(), at),
                    gpui::size(bounds.size.width, height),
                ),
                mask,
                self.list,
                &self.scroll,
            );
        }
        if changed {
            let view = window.current_view();
            cx.defer(move |cx| cx.notify(view));
        }
        built
    }

    fn paint(
        &mut self,
        _: Option<&gpui::GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        _: gpui::Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        built: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        for row in built {
            row.paint(window, cx);
        }
    }
}

#[derive(IntoElement)]
pub(super) struct Row {
    key: SharedString,
    id: String,
    title: String,
    meta: String,
    notice: TranscriptNotice,
    focus: Option<FocusHandle>,
}

impl Row {
    pub(super) fn new(session: &str, notice: &TranscriptNotice) -> Option<Self> {
        let (id, title, meta) = match notice {
            TranscriptNotice::Recall(record) => {
                let summary = recall::summary(record)?;
                (record["id"].as_str()?, summary.title, summary.meta)
            }
            TranscriptNotice::Lifecycle(step) => {
                (step.id.as_str(), step.title().into(), step.metadata())
            }
        };
        Some(Self {
            key: row_key(session, notice)?,
            id: id.into(),
            title,
            meta,
            notice: notice.clone(),
            focus: None,
        })
    }
}

impl RenderOnce for Row {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        let (open, withheld) = KEPT.with_borrow(|kept| {
            kept.get(&self.key)
                .map_or((false, false), |kept| (kept.open, kept.withheld))
        });
        let palette = frame_palette();
        let (muted, edge) = (palette.secondary_ink, palette.divider);
        let title = crate::view::safe_text(&self.title);
        let label = format!("{title} · {}", self.meta);
        let is_recall = matches!(self.notice, TranscriptNotice::Recall(_));
        let toggle = self.key.clone();
        let header = summary_header(title, &self.meta, open, muted)
            .id("notice-summary")
            .debug_selector(|| {
                if is_recall {
                    "recall-summary".into()
                } else {
                    format!("lifecycle-summary-{}", self.id)
                }
            })
            .role(Role::Button)
            .aria_label(label)
            .aria_expanded(open)
            .focusable()
            .tab_stop(true)
            .when_some(self.focus.as_ref(), |header, focus| {
                header.track_focus(focus)
            })
            .focus_visible(|style| style.underline())
            .cursor_pointer()
            .on_click(move |_, window, _| {
                KEPT.with_borrow_mut(|kept| {
                    let kept = kept.entry(toggle.clone()).or_default();
                    kept.open = !kept.open;
                });
                window.refresh();
            });
        let mut row = div()
            .id(self.key.clone())
            .flex()
            .flex_col()
            .w_full()
            .min_w_0()
            .border_t_1()
            .border_color(rgb(edge))
            .child(header);
        if open {
            let mut detail = div().flex().flex_col().min_w_0().gap_1().px_3().pb_2();
            let details: Vec<(String, String)> = match &self.notice {
                TranscriptNotice::Recall(record) => recall::details(record, withheld)
                    .into_iter()
                    .map(|item| (item.label, item.value))
                    .collect(),
                TranscriptNotice::Lifecycle(step) => step
                    .details()
                    .into_iter()
                    .map(|(label, value)| (label.into(), value))
                    .collect(),
            };
            for (label, value) in details {
                let value = crate::view::safe_text(&value);
                if is_recall && label == "withheld" {
                    let mouse = self.key.clone();
                    detail = detail.child(
                        div()
                            .id("recall-withheld")
                            .debug_selector(|| "recall-withheld".into())
                            .role(Role::Button)
                            .aria_label(value.clone())
                            .aria_expanded(withheld)
                            .focusable()
                            .tab_stop(true)
                            .focus_visible(|style| style.underline())
                            .cursor_pointer()
                            .text_color(rgb(muted))
                            .child(value)
                            .on_click(move |_, window, _| {
                                KEPT.with_borrow_mut(|kept| {
                                    let kept = kept.entry(mouse.clone()).or_default();
                                    kept.withheld = !kept.withheld;
                                });
                                window.refresh();
                            }),
                    );
                } else {
                    let line = if label.is_empty() {
                        value.clone()
                    } else {
                        format!("{label}: {value}")
                    };
                    detail = detail.child(
                        div()
                            .min_w_0()
                            .debug_selector(|| {
                                if is_recall {
                                    format!("recall-detail-{value}")
                                } else {
                                    format!("lifecycle-detail-{}-{line}", self.id)
                                }
                            })
                            .child(line),
                    );
                }
            }
            row = row.child(detail);
        }
        row
    }
}

fn summary_header(title: String, meta: &str, open: bool, muted: u32) -> Div {
    div()
        .flex()
        .items_center()
        .w_full()
        .min_w_0()
        .gap_2()
        .px_2()
        .py_1()
        .child(
            div()
                .flex_none()
                .text_color(rgb(muted))
                .child(if open { "▾" } else { "▸" }),
        )
        .child(
            div()
                .debug_selector(|| "recall-title".into())
                .flex_1()
                .min_w_0()
                .truncate()
                .child(title),
        )
        .when(!meta.is_empty(), |header| {
            header.child(
                div()
                    .debug_selector(|| "recall-metadata".into())
                    .flex_none()
                    .whitespace_nowrap()
                    .text_color(rgb(muted))
                    .child(meta.to_owned()),
            )
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{
        Context, KeyDownEvent, KeyUpEvent, Keystroke, PlatformInput, TestAppContext,
        VisualTestContext, px, size,
    };
    use serde_json::{Value, json};

    struct Conversation(ui::State, super::super::TranscriptUi);
    impl Render for Conversation {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .flex()
                .flex_col()
                .size_full()
                .child(super::super::transcript(
                    &self.0,
                    crate::presentation::Presentation::default(),
                    crate::presentation::shell_palette("dark", true),
                    false,
                    Rc::new(|_| {}),
                    Rc::new(|_, _, _, _| {}),
                    &self.1,
                ))
        }
    }

    fn press(cx: &mut VisualTestContext, key: &'static str) {
        let keystroke = Keystroke::parse(key).unwrap();
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.dispatch_event(
                PlatformInput::KeyDown(KeyDownEvent {
                    keystroke: keystroke.clone(),
                    is_held: false,
                    prefer_character_input: false,
                }),
                cx,
            );
            window.dispatch_event(PlatformInput::KeyUp(KeyUpEvent { keystroke }), cx);
        });
        cx.run_until_parked();
    }

    fn conversation(messages: Vec<ui::Message>, records: Vec<Value>) -> ui::State {
        let mut state = ui::State::default();
        state.connection.phase = ui::ConnectionPhase::Ready {
            revision: 4,
            version: "test".into(),
            pid: 1,
        };
        state.chat.session = Some(ui::SessionRow {
            id: "ses_fixture".into(),
            title: "Test".into(),
            directory: None,
            parent_id: None,
            origin: None,
            activity: 0,
            archived: false,
            removed: false,
            pinned: false,
            ordinary: true,
            status_known: true,
            running: false,
            waiting: false,
        });
        state.chat.transcript = ui::Read::Ready(ui::AtRevision {
            revision: 4,
            value: messages,
        });
        state.chat.transcript_history = Some(ui::TranscriptHistory {
            session_id: "ses_fixture".into(),
            revision: 4,
            generation: 0,
            list: 0,
            notices: ui::Read::Ready(crate::workspace::transcript_notices(&records)),
            position: None,
        });
        state
    }

    fn steps(range: std::ops::Range<u64>) -> Vec<Value> {
        range
            .map(|index| {
                json!({"type":"session.lifecycle.recorded","id":format!("n{index:03}"),"created":index + 1,"data":{"sessionID":"ses_fixture","step":index,"decision":"recover","basis":"unsettled","recovery":true,"recalled":false}})
            })
            .collect()
    }

    fn mount(
        cx: &mut TestAppContext,
        state: ui::State,
    ) -> (gpui::Entity<Conversation>, &mut VisualTestContext) {
        let (view, cx) = cx.add_window_view(move |_, _| Conversation(state, Default::default()));
        cx.simulate_resize(size(px(600.), px(300.)));
        cx.run_until_parked();
        (view, cx)
    }

    fn show(
        view: &gpui::Entity<Conversation>,
        cx: &mut VisualTestContext,
        change: impl FnOnce(&mut ui::State),
    ) {
        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                change(&mut view.0);
                cx.notify();
            })
        });
        cx.run_until_parked();
    }

    fn list(state: &mut ui::State, records: &[Value]) {
        let history = state.chat.transcript_history.as_mut().unwrap();
        history.list += 1;
        history.notices = ui::Read::Ready(crate::workspace::transcript_notices(records));
    }

    fn message(id: &str, created: u64) -> ui::Message {
        ui::Message {
            id: id.into(),
            created,
            streaming: false,
            author: "You".into(),
            text: "Message".into(),
            from_user: true,
            delivery: ui::DeliveryStatus::Sent,
            parts: vec![],
            rating: None,
        }
    }

    #[gpui::test]
    fn an_open_receipt_stays_open_when_older_ones_arrive_and_groups_merge(cx: &mut TestAppContext) {
        let mut records = steps(40..42);
        let (view, cx) = mount(
            cx,
            conversation(vec![message("msg_a", 41)], records.clone()),
        );
        let header = cx.debug_bounds("lifecycle-summary-n040").unwrap();
        cx.simulate_click(header.center(), Default::default());
        cx.run_until_parked();
        assert!(cx.debug_bounds("lifecycle-detail-n040-step: 40").is_some());
        records.splice(0..0, steps(38..40));
        show(&view, cx, |state| list(state, &records));
        assert!(cx.debug_bounds("lifecycle-detail-n040-step: 40").is_some());
        show(&view, cx, |state| {
            state.chat.transcript = ui::Read::Ready(ui::AtRevision {
                revision: 4,
                value: vec![],
            });
        });
        assert!(cx.debug_bounds("lifecycle-detail-n040-step: 40").is_some());
    }

    #[gpui::test]
    fn tab_reaches_every_receipt_in_order_and_brings_it_on_screen(cx: &mut TestAppContext) {
        let (_, cx) = mount(cx, conversation(vec![], steps(0..80)));
        for index in 0..80 {
            cx.update(|window, cx| window.focus_next(cx));
            cx.run_until_parked();
            press(cx, "enter");
            let detail: &'static str = format!("lifecycle-detail-n{index:03}-step: {index}").leak();
            assert!(
                cx.debug_bounds(detail).is_some(),
                "Tab did not reach n{index:03}"
            );
            let header: &'static str = format!("lifecycle-summary-n{index:03}").leak();
            let bounds = cx.debug_bounds(header).unwrap();
            assert!(
                bounds.top() >= px(0.) && bounds.top() < px(300.),
                "n{index:03} is off screen at {bounds:?}"
            );
            press(cx, "enter");
        }
    }

    #[gpui::test]
    fn a_replaced_list_of_the_same_length_is_placed_again(cx: &mut TestAppContext) {
        let (view, cx) = mount(cx, conversation(vec![], steps(0..2)));
        assert!(cx.debug_bounds("lifecycle-summary-n000").is_some());
        let next = crate::workspace::transcript_notices(&steps(7..9));
        show(&view, cx, |state| {
            let history = state.chat.transcript_history.as_mut().unwrap();
            history.list += 1;
            if let ui::Read::Ready(rows) = &mut history.notices {
                for (row, next) in rows.iter_mut().zip(next) {
                    *row = next;
                }
            }
        });
        assert!(cx.debug_bounds("lifecycle-summary-n007").is_some());
        assert!(cx.debug_bounds("lifecycle-summary-n000").is_none());
    }

    #[gpui::test]
    fn the_receipt_being_read_stays_put_while_older_ones_arrive(cx: &mut TestAppContext) {
        let (view, cx) = mount(cx, conversation(vec![], steps(100..200)));
        let first = cx.debug_bounds("lifecycle-summary-n100").unwrap();
        let second = cx.debug_bounds("lifecycle-summary-n101").unwrap();
        let row = second.top() - first.top();
        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                view.1
                    .scroll()
                    .set_offset(gpui::point(px(0.), -(row * 40.)));
                cx.notify();
            })
        });
        cx.run_until_parked();
        let before = cx.debug_bounds("lifecycle-summary-n143").unwrap();
        show(&view, cx, |state| list(state, &steps(60..200)));
        let after = cx.debug_bounds("lifecycle-summary-n143").unwrap();
        assert!(
            (after.top() - before.top()).abs() < px(1.),
            "the row moved from {before:?} to {after:?}"
        );
    }

    fn talk() -> ui::State {
        conversation(
            (0..30)
                .map(|index| message(&format!("msg_{index:02}"), 1_000 + index))
                .collect(),
            vec![],
        )
    }

    fn scroll_to(
        view: &gpui::Entity<Conversation>,
        cx: &mut VisualTestContext,
        place: impl FnOnce(Pixels) -> Pixels,
    ) {
        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                let scroll = view.1.scroll();
                scroll.set_offset(gpui::point(px(0.), -place(scroll.max_offset().y)));
                cx.notify();
            })
        });
        cx.run_until_parked();
    }

    fn top_of(cx: &mut VisualTestContext, id: &'static str) -> Pixels {
        cx.debug_bounds(id).unwrap().top()
    }

    fn stays_put(cx: &mut TestAppContext, place: fn(Pixels) -> Pixels, id: &'static str) {
        let (view, cx) = mount(cx, talk());
        scroll_to(&view, cx, place);
        let before = top_of(cx, id);
        show(&view, cx, |state| list(state, &steps(0..40)));
        let after = top_of(cx, id);
        assert!(
            (after - before).abs() < px(1.),
            "{id} moved from {before:?} to {after:?}"
        );
    }

    #[gpui::test]
    fn a_message_read_a_little_above_the_end_stays_put_while_older_receipts_arrive(
        cx: &mut TestAppContext,
    ) {
        stays_put(cx, |max| max - px(40.), "transcript-4-msg_28");
    }

    #[gpui::test]
    fn a_message_read_far_up_stays_put_while_older_receipts_arrive(cx: &mut TestAppContext) {
        stays_put(cx, |max| max * 0.2, "transcript-4-msg_07");
    }

    #[gpui::test]
    fn a_reader_at_the_end_stays_at_the_end_while_older_receipts_arrive(cx: &mut TestAppContext) {
        stays_put(cx, |max| max, "transcript-4-msg_29");
    }

    #[gpui::test]
    fn a_session_switched_while_older_receipts_arrive_is_not_scrolled_by_the_old_one(
        cx: &mut TestAppContext,
    ) {
        let (view, cx) = mount(cx, talk());
        scroll_to(&view, cx, |max| max * 0.5);
        scroll_to(&view, cx, |_| px(0.));
        scroll_to(&view, cx, |max| max * 0.5);
        show(&view, cx, |state| {
            state.chat.session.as_mut().unwrap().id = "ses_other".into();
            state.chat.transcript_history.as_mut().unwrap().session_id = "ses_other".into();
            list(state, &steps(0..40));
        });
        let offset = cx.update(|_, cx| view.read(cx).1.scroll().offset().y);
        cx.update(|_, cx| view.update(cx, |_, cx| cx.notify()));
        cx.run_until_parked();
        let max = cx.update(|_, cx| view.read(cx).1.scroll().max_offset().y);
        assert!(max > px(0.));
        assert_eq!(
            cx.update(|_, cx| view.read(cx).1.scroll().offset().y),
            offset
        );
        let top = top_of(cx, "transcript-4-msg_07");
        assert!(top > px(300.), "the old Session's row was held: {top:?}");
    }

    struct Focus(ui::State, super::super::TranscriptUi);
    impl Render for Focus {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let ui::Read::Ready(messages) = &self.0.chat.transcript else {
                panic!("expected messages");
            };
            let units = crate::atelier::units(&messages.value, true);
            div()
                .flex()
                .flex_col()
                .size_full()
                .child(super::super::focus_sheet(
                    &self.0,
                    &units,
                    None,
                    None,
                    crate::presentation::Presentation::default(),
                    crate::presentation::shell_palette("dark", true),
                    false,
                    Rc::new(|_| {}),
                    Rc::new(|_, _, _, _| {}),
                    &self.1,
                ))
        }
    }

    #[gpui::test]
    fn a_prompt_read_in_focus_stays_put_while_older_receipts_arrive(cx: &mut TestAppContext) {
        let (view, cx) = cx.add_window_view(|_, _| Focus(talk(), Default::default()));
        cx.simulate_resize(size(px(600.), px(300.)));
        cx.run_until_parked();
        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                let scroll = view.1.scroll();
                let max = scroll.max_offset().y;
                scroll.set_offset(gpui::point(px(0.), -(max * 0.3)));
                cx.notify();
            })
        });
        cx.run_until_parked();
        let id = (0..30)
            .map(|index| -> &'static str { format!("focus-prompt-msg_{index:02}").leak() })
            .find(|id| {
                cx.debug_bounds(id)
                    .is_some_and(|bounds| bounds.top() > px(20.) && bounds.top() < px(250.))
            })
            .expect("a prompt on screen");
        let before = top_of(cx, id);
        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                list(&mut view.0, &steps(0..40));
                cx.notify();
            })
        });
        cx.run_until_parked();
        let after = top_of(cx, id);
        assert!(
            (after - before).abs() < px(1.),
            "{id} moved from {before:?} to {after:?}"
        );
    }

    #[test]
    fn recall_rows_follow_same_time_messages_and_precede_next_turn() {
        let message = |id, created| ui::Message {
            id: format!("msg_{id}"),
            created,
            streaming: false,
            author: String::new(),
            text: String::new(),
            from_user: true,
            delivery: ui::DeliveryStatus::Sent,
            parts: vec![],
            rating: None,
        };
        let messages = [
            message(1, 10),
            message(2, 30),
            message(3, 20),
            message(4, 30),
            message(5, 40),
        ];
        let rows = [
            json!({"id":"tail","created":40}),
            json!({"id":"b","created":10}),
            json!({"id":"after-tied-messages","created":30}),
            json!({"id":"a","created":10}),
            json!({"id":"before-first-later-message","created":21}),
            json!({"id":"first","created":0}),
            json!({"id":"before-last-message","created":35}),
        ];
        let rows = rows.map(|row| TranscriptNotice::Recall(std::sync::Arc::new(row)));
        let groups = placements_with_floor(&messages, &rows, None)
            .into_iter()
            .map(|records| {
                records
                    .into_iter()
                    .map(|notice| match notice {
                        TranscriptNotice::Recall(record) => record["id"].as_str().unwrap(),
                        _ => panic!("expected recall fixture"),
                    })
                    .collect::<Vec<_>>()
            })
            .collect::<Vec<_>>();
        assert_eq!(
            groups,
            [
                vec!["first"],
                vec!["a", "b", "before-first-later-message"],
                vec![],
                vec![],
                vec!["after-tied-messages", "before-last-message"],
                vec!["tail"],
            ]
        );
    }

    #[test]
    fn a_hundred_and_fifty_receipts_across_loaded_messages_are_all_placed() {
        let message = |id: &str, created: u64| ui::Message {
            id: id.into(),
            created,
            streaming: false,
            author: String::new(),
            text: String::new(),
            from_user: true,
            delivery: ui::DeliveryStatus::Sent,
            parts: vec![],
            rating: None,
        };
        let messages = [message("a", 10), message("b", 200), message("c", 300)];
        let records = (0..150_u64)
            .map(|index| {
                TranscriptNotice::Recall(std::sync::Arc::new(
                    json!({"id":format!("r{index:03}"),"created":index + 11}),
                ))
            })
            .collect::<Vec<_>>();
        let placed = placements_with_floor(&messages, &records, None);
        assert_eq!(placed.iter().map(Vec::len).sum::<usize>(), 150);
        assert_eq!(placed[1].len(), 150);
    }

    #[test]
    fn only_notices_of_history_that_is_not_loaded_are_left_out() {
        let step = ui::Message {
            id: "msg_step".into(),
            created: 600,
            streaming: false,
            author: "GSD".into(),
            text: String::new(),
            from_user: false,
            delivery: ui::DeliveryStatus::Sent,
            parts: vec![],
            rating: None,
        };
        let rows = [
            TranscriptNotice::Recall(std::sync::Arc::new(json!({"id": "early", "created": 100}))),
            TranscriptNotice::Recall(std::sync::Arc::new(json!({"id": "late", "created": 650}))),
        ];
        let messages = [step];
        for (older, expected) in [(false, [1, 1]), (true, [0, 1])] {
            let floor = window_floor(&messages, older);
            let groups = placements_with_floor(&messages, &rows, floor)
                .iter()
                .map(Vec::len)
                .collect::<Vec<_>>();
            assert_eq!(groups, expected);
        }
    }

    #[gpui::test]
    fn a_receipt_that_changes_in_place_is_drawn_again(cx: &mut TestAppContext) {
        let records = |subject: &str| {
            vec![
                json!({"type":"session.cue.detected","id":"evt_cue","created":1,"data":{"cueID":"cue","kind":"path","subject":subject}}),
                json!({"type":"session.recall.recorded","id":"recall_path","created":2,"data":{"key":"recall_path","trigger":"cue","cueID":"cue","methods":["exact"],"outcome":"injected","items":[{"kind":"memory","id":"facts/writer","stage":"injected","method":"exact","reason":"path","source":{"id":"facts/writer","revision":"r1"}}],"elapsedMs":3,"injectedTokens":12}}),
            ]
        };
        let (view, cx) = mount(cx, conversation(vec![], records("apps/before.rs")));
        cx.simulate_resize(size(px(600.), px(1000.)));
        let header = cx.debug_bounds("recall-summary").unwrap();
        cx.simulate_click(header.center(), Default::default());
        assert!(
            cx.debug_bounds("recall-detail-file path · apps/before.rs")
                .is_some()
        );
        show(&view, cx, |state| {
            *state = conversation(vec![], records("apps/after.rs"))
        });
        cx.run_until_parked();
        assert!(
            cx.debug_bounds("recall-detail-file path · apps/after.rs")
                .is_some()
        );
    }

    #[gpui::test]
    fn recall_receipt_versions_disclose_only_recorded_components(cx: &mut TestAppContext) {
        for version in [1, 2] {
            let event = crate::ui_state_tests::recall_receipt("ses_fixture", version);
            let (_, cx) = mount(cx, conversation(vec![], vec![event]));
            cx.simulate_resize(size(px(600.), px(1000.)));
            let source = "recall-detail-facts/writer @ r3";
            assert!(cx.debug_bounds("recall-summary").is_some());
            assert!(cx.debug_bounds(source).is_none());
            cx.update(|window, cx| window.focus_next(cx));
            press(cx, "enter");
            assert!(cx.debug_bounds(source).is_some());
            assert!(
                cx.debug_bounds("recall-detail-bm25 1.5 · semantic 0.25 · rrf 0.03 · rank 1")
                    .is_some()
            );
            for detail in [
                "recall-detail-bm25 4 · semantic 1",
                "recall-detail-fused",
                "recall-detail-bytes 24..79",
            ] {
                assert_eq!(
                    cx.debug_bounds(detail).is_some(),
                    version == 2,
                    "v{version}: {detail}"
                );
            }
            press(cx, "space");
            assert!(cx.debug_bounds(source).is_none());
        }
    }

    #[gpui::test]
    fn recall_rows_give_a_tool_error_and_a_path_reason_in_plain_words(cx: &mut TestAppContext) {
        for (id, kind, subject, reason, title, cue_row, reason_row) in [
            (
                "recall_error",
                "tool_error",
                "shell",
                "tool-error",
                "Recalled 1 memory: facts/writer · tool error in shell",
                "recall-detail-tool error · shell",
                "recall-detail-tool error",
            ),
            (
                "recall_path",
                "path",
                "apps/store/writer.rs",
                "path",
                "Recalled 1 memory: facts/writer · file path apps/store/writer.rs",
                "recall-detail-file path · apps/store/writer.rs",
                "recall-detail-file path",
            ),
        ] {
            let records = vec![
                json!({"type":"session.cue.detected","id":"evt_cue","created":1,"data":{"cueID":"cue","kind":kind,"subject":subject}}),
                json!({"type":"session.recall.recorded","id":id,"created":2,"data":{"key":id,"trigger":"cue","cueID":"cue","methods":["exact"],"outcome":"injected","items":[{"kind":"memory","id":"facts/writer","stage":"injected","method":"exact","reason":reason,"source":{"id":"facts/writer","revision":"r1"}}],"elapsedMs":3,"injectedTokens":12}}),
                json!({"type":"session.recall.recorded","id":"recall_none","created":3,"data":{"key":"none","trigger":"prompt","methods":[],"outcome":"abstained","abstention":"no_match","items":[],"elapsedMs":2,"injectedTokens":0}}),
                json!({"type":"session.recall.recorded","id":"recall_restored","created":4,"data":{"key":"restored","trigger":"prompt","methods":["exact"],"outcome":"restored","items":[{"kind":"memory","id":"facts/writer","stage":"restored","method":"exact","source":{"id":"facts/writer","revision":"r1"}}],"elapsedMs":2,"injectedTokens":12}}),
            ];
            let notices = crate::workspace::transcript_notices(&records);
            let titles = placements_with_floor(&[], &notices, None)
                .concat()
                .into_iter()
                .map(|notice| Row::new("ses_fixture", notice).map(|row| row.title))
                .collect::<Vec<_>>();
            assert_eq!(titles, [Some(title.to_owned())]);
            let (_, cx) = mount(cx, conversation(vec![], records));
            cx.simulate_resize(size(px(600.), px(1000.)));
            let header = cx.debug_bounds("recall-summary").unwrap();
            cx.simulate_click(header.center(), Default::default());
            assert!(cx.debug_bounds(cue_row).is_some(), "{cue_row}");
            assert!(cx.debug_bounds(reason_row).is_some(), "{reason_row}");
        }
    }

    #[gpui::test]
    fn recall_row_shrinks_title_keeps_metadata_and_discloses_only_current_session(
        cx: &mut TestAppContext,
    ) {
        let items = [
            json!({"id":"extended-memory-title".repeat(20),"kind":"memory","stage":"injected","method":"exact","source":{"id":"guide","revision":"revision"}}),
            json!({"id":"undelivered-guide","kind":"memory","stage":"selected","method":"bm25","source":{"id":"another","revision":"revision"}}),
        ];
        let state = conversation(
            vec![],
            vec![
                json!({"type":"session.recall.recorded","id":"recall_fixture","created":1,"data":{"key":"recall-fixture","methods":["exact","bm25"],"outcome":"injected","trigger":"prompt","items":items,"elapsedMs":7,"injectedTokens":8}}),
            ],
        );
        let (view, cx) = cx.add_window_view(move |_, _| Conversation(state, Default::default()));
        let viewport = size(px(300.), px(1000.));
        cx.simulate_resize(viewport);
        let header = cx.debug_bounds("recall-summary").unwrap();
        let title = cx.debug_bounds("recall-title").unwrap();
        let metadata = cx.debug_bounds("recall-metadata").unwrap();
        assert!(title.right() <= metadata.left() && metadata.right() <= header.right());
        assert_eq!(title.size.height, metadata.size.height);
        assert!(cx.debug_bounds("recall-withheld").is_none());
        cx.update(|window, cx| window.focus_next(cx));
        for key in ["enter", "space"] {
            press(cx, key);
            assert!(
                cx.debug_bounds("recall-withheld").is_some(),
                "{key} should open the focused recall row"
            );
            press(cx, key);
            assert!(
                cx.debug_bounds("recall-withheld").is_none(),
                "{key} should close the focused recall row"
            );
        }
        cx.simulate_click(header.center(), Default::default());
        let withheld = cx.debug_bounds("recall-withheld").unwrap();
        assert!(
            cx.debug_bounds("recall-detail-memory undelivered-guide")
                .is_none()
        );
        assert!(withheld.bottom() <= viewport.height);
        cx.simulate_click(withheld.center(), Default::default());
        assert!(
            cx.debug_bounds("recall-detail-memory undelivered-guide")
                .is_some(),
            "clicking the withheld disclosure at {withheld:?} should show the item"
        );
        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                view.0.chat.session.as_mut().unwrap().id = "ses_other".into();
                cx.notify();
            })
        });
        assert!(cx.debug_bounds("recall-summary").is_none());
    }

    #[gpui::test]
    fn lifecycle_notices_interleave_with_recall_and_optionally_show_details(
        cx: &mut TestAppContext,
    ) {
        let message = |id: &str, created| ui::Message {
            id: id.into(),
            created,
            streaming: false,
            author: "You".into(),
            text: "Message".into(),
            from_user: true,
            delivery: ui::DeliveryStatus::Sent,
            parts: vec![],
            rating: None,
        };
        let lifecycle = |id, created, step, decision, basis| json!({"type":"session.lifecycle.recorded","id":id,"created":created,"data":{"sessionID":"ses_fixture","step":step,"decision":decision,"basis":basis,"recovery":true,"recalled":false}});
        let records = vec![
            lifecycle("b", 1, 1, "recover", "unsettled"),
            lifecycle("resolved", 8, 1, "recover", "unsettled"),
            lifecycle("resolved", 9, 1, "complete", "answered"),
            lifecycle("continued", 13, 2, "continue", "tool_results"),
            lifecycle("b", 10, 3, "recover", "silent"),
            lifecycle("ending", 80, 4, "complete", "truncated"),
            json!({"type":"session.harness.proposed","id":"proposed","created":15,"data":{"candidates":2}}),
            json!({"type":"session.recall.recorded","id":"a","created":10,"data":{"key":"recall-a","outcome":"injected","trigger":"prompt","methods":["exact"],"items":[{"id":"guide","kind":"memory","stage":"injected","method":"exact","source":{"id":"guide","revision":"r1"}}],"elapsedMs":7,"injectedTokens":8}}),
        ];
        let state = conversation(
            vec![message("msg_first", 10), message("msg_second", 40)],
            records,
        );
        let (_, cx) = cx.add_window_view(move |_, _| Conversation(state, Default::default()));
        let restart = cx
            .debug_bounds("lifecycle-summary-b")
            .expect("recovery row");
        assert!(
            cx.debug_bounds("transcript-4-msg_first").unwrap().bottom()
                <= cx.debug_bounds("recall-summary").unwrap().top()
        );
        assert!(cx.debug_bounds("recall-summary").unwrap().bottom() <= restart.top());
        assert!(restart.bottom() <= cx.debug_bounds("transcript-4-msg_second").unwrap().top());
        assert!(
            cx.debug_bounds("transcript-4-msg_second").unwrap().bottom()
                <= cx.debug_bounds("lifecycle-summary-ending").unwrap().top()
        );
        for hidden in [
            "lifecycle-summary-resolved",
            "lifecycle-summary-continued",
            "lifecycle-summary-proposed",
            "lifecycle-detail-b-step: 3",
        ] {
            assert!(cx.debug_bounds(hidden).is_none());
        }
        cx.update(|window, cx| {
            window.focus_next(cx);
            window.focus_next(cx);
            window.focus_next(cx);
        });
        press(cx, "enter");
        for visible in [
            "lifecycle-detail-b-step: 3",
            "lifecycle-detail-b-decision: recover",
            "lifecycle-detail-b-ending: no reply",
            "lifecycle-detail-b-recovery step: yes",
            "lifecycle-detail-b-recall injected: no",
        ] {
            assert!(cx.debug_bounds(visible).is_some(), "{visible}");
        }
        assert!(cx.debug_bounds("lifecycle-detail-b-step: 1").is_none());
        assert!(cx.debug_bounds("lifecycle-detail-ending-step: 4").is_none());
        press(cx, "space");
        assert!(cx.debug_bounds("lifecycle-detail-b-step: 3").is_none());
    }

    #[gpui::test]
    fn five_thousand_receipts_build_only_the_rows_near_the_screen(cx: &mut TestAppContext) {
        let records = (0..5_000_u64)
            .map(|index| {
                json!({"type":"session.recall.recorded","id":format!("r{index:04}"),"created":index + 11,"data":{"key":format!("k{index}"),"trigger":"prompt","methods":["bm25"],"outcome":"injected","items":[{"kind":"memory","id":"facts/one","stage":"injected","method":"bm25","source":{"id":"seed","revision":"1"}}],"elapsedMs":3,"injectedTokens":12}})
            })
            .collect::<Vec<_>>();
        BUILT.set(0);
        PLACEMENTS.set(0);
        let (view, cx) = cx.add_window_view(|_, _| {
            Conversation(conversation(vec![], records), Default::default())
        });
        cx.simulate_resize(size(px(900.), px(700.)));
        cx.run_until_parked();
        let built = BUILT.get();
        assert!(built > 0, "no receipt was built");
        BUILT.set(0);
        view.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        assert!(BUILT.get() < 400, "one frame built {} rows", BUILT.get());
        assert_eq!(PLACEMENTS.get(), 1);
    }
}
