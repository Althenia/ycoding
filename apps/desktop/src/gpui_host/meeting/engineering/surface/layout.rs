use super::*;
use gpui::{CursorStyle, MouseButton};

pub(super) struct Rows(pub Vec<(String, AnyElement)>);

impl Rows {
    pub(super) fn new() -> Self {
        Self(Vec::new())
    }

    pub(super) fn push(&mut self, key: impl Into<String>, body: impl IntoElement) {
        self.0.push((key.into(), body.into_any_element()));
    }
}

pub(super) fn stacked(width: f32) -> bool {
    width < 800.
}

fn edge(width: f32, ratio: Option<f32>) -> f32 {
    (width * ratio.unwrap_or(0.42)).clamp(308., (width - 348.).max(308.))
}

fn resize_bar(reader: &Reader, available: f32, position: f32, p: ShellPalette) -> Stateful<Div> {
    let drag = reader.dragging.clone();
    let ratio = reader.split.clone();
    div()
        .id("meeting-engineering-split")
        .scene_probe("meeting-engineering-split")
        .role(Role::Splitter)
        .aria_label("Resize evidence with the left and right arrows")
        .flex_none()
        .w(px(14.))
        .h_full()
        .flex()
        .justify_center()
        .cursor(CursorStyle::ResizeColumn)
        .focusable()
        .tab_stop(true)
        .hover(move |style| style.bg(rgb(p.hover)))
        .focus_visible(move |style| {
            style
                .bg(rgb(p.current))
                .border_1()
                .border_color(rgb(p.focus))
        })
        .child(div().w(px(1.)).h_full().bg(rgb(p.divider)))
        .on_mouse_down(MouseButton::Left, move |event, _, cx| {
            drag.set(Some((f32::from(event.position.x), position)));
            cx.stop_propagation();
        })
        .on_key_down(move |event, window, cx| {
            if event.keystroke.modifiers.modified() {
                return;
            }
            let change = match event.keystroke.key.as_str() {
                "left" => -20.,
                "right" => 20.,
                _ => return,
            };
            ratio.set(Some(
                edge(available, Some((position + change) / available)) / available,
            ));
            window.refresh();
            cx.stop_propagation();
        })
}

fn anchor(scroll: &ScrollHandle, old: &[String], new: &[String], window: &mut Window) {
    if old == new || scroll.offset().y >= px(0.) {
        return;
    }
    let top = scroll.top_item();
    let Some(next) = old
        .get(top)
        .and_then(|key| new.iter().position(|k| k == key))
    else {
        return;
    };
    let Some(bounds) = scroll.bounds_for_item(top) else {
        return;
    };
    let original = scroll.offset();
    let y = bounds.top() - scroll.bounds().top() + original.y;
    let scroll = scroll.clone();
    window.on_next_frame(move |window, _| {
        if let Some(row) = scroll.bounds_for_item(next)
            && scroll.offset() == original
        {
            let offset =
                (scroll.bounds().top() + y - row.top()).clamp(-scroll.max_offset().y, px(0.));
            if original.y != offset {
                scroll.set_offset(gpui::point(px(0.), offset));
                window.refresh();
            }
        }
    });
}

fn pane(
    panel: &mut Panel,
    rows: Rows,
    evidence: bool,
    p: ShellPalette,
    window: &mut Window,
    cx: &App,
) -> Stateful<Div> {
    let (id, label) = if evidence {
        (
            "meeting-engineering-evidence",
            "Evidence and project sources",
        )
    } else {
        (
            "meeting-engineering-reading",
            "Private findings and follow-through",
        )
    };
    let scroll = panel.engineering_scroll(evidence).clone();
    let focus = panel.engineering_focus(evidence).unwrap().clone();
    let place = &mut panel.engineering.place;
    let keys = rows
        .0
        .iter()
        .map(|(key, _)| key.clone())
        .collect::<Vec<_>>();
    let previous = if evidence {
        &mut place.evidence_keys
    } else {
        &mut place.reading_keys
    };
    anchor(&scroll, previous, &keys, window);
    *previous = keys;
    let mut handles = Vec::new();
    let mut body = scroll_viewport(column().min_w_0().gap_0().px_2(), id)
        .role(Role::Group)
        .aria_label(label)
        .track_focus(&focus)
        .track_scroll(&scroll)
        .focus_visible(move |style| style.border_color(rgb(p.focus)))
        .border_1()
        .border_color(gpui::transparent_black());
    for (index, (key, child)) in rows.0.into_iter().enumerate() {
        let handle = place
            .rows
            .entry(key)
            .or_insert_with(|| cx.focus_handle().tab_stop(true))
            .clone();
        handles.push(handle.clone());
        let row = div()
            .id((id, index))
            .w_full()
            .min_w_0()
            .flex_none()
            .py_2()
            .track_focus(&handle)
            .focus_visible(move |style| style.bg(rgb(p.hover)).shadow(shell::glow(p)))
            .child(child);
        body = body.child(row);
    }
    body.on_key_down(move |event, window, cx| {
        if event.keystroke.modifiers.modified() {
            return;
        }
        let active = handles.iter().position(|handle| handle.is_focused(window));
        if active.is_none() && !focus.is_focused(window) {
            return;
        }
        let last = handles.len().saturating_sub(1);
        let next = match event.keystroke.key.as_str() {
            "up" => active.map_or(scroll.top_item(), |i| i.saturating_sub(1)),
            "down" => active.map_or(scroll.top_item(), |i| (i + 1).min(last)),
            "home" => 0,
            "end" => last,
            "pageup" | "pagedown" => {
                let delta = if event.keystroke.key == "pageup" {
                    scroll.bounds().size.height
                } else {
                    -scroll.bounds().size.height
                };
                scroll.set_offset(gpui::point(
                    px(0.),
                    (scroll.offset().y + delta).clamp(-scroll.max_offset().y, px(0.)),
                ));
                window.refresh();
                cx.stop_propagation();
                return;
            }
            _ => return,
        };
        if let Some(focus) = handles.get(next) {
            window.focus(focus, cx);
            scroll.scroll_to_item(next);
            window.refresh();
            cx.stop_propagation();
        }
    })
}

pub(super) fn panes(
    panel: &mut Panel,
    mut left: Rows,
    right: Rows,
    width: f32,
    window: &mut Window,
    cx: &mut App,
    p: ShellPalette,
) -> AnyElement {
    let narrow = stacked(width);
    let reader = &mut panel.engineering;
    reader.place.stacked = narrow;
    reader
        .place
        .focus
        .get_or_insert_with(|| cx.focus_handle().tab_stop(true));
    reader
        .place
        .evidence_focus
        .get_or_insert_with(|| cx.focus_handle().tab_stop(true));
    if let Some(focus) = reader.focus_next.take() {
        window.focus(&focus, cx);
    }
    let visible = left
        .0
        .iter()
        .chain(&right.0)
        .map(|(k, _)| k)
        .collect::<HashSet<_>>();
    reader.place.rows.retain(|k, _| visible.contains(k));
    if narrow {
        let at = left.0.len();
        let focus = reader.place.evidence_focus.as_ref().unwrap();
        if focus.is_focused(window) {
            reader.place.reading.scroll_to_item(at);
        }
        left.0.extend(right.0);
        let (key, header) = left.0.remove(at);
        left.0.insert(
            at,
            (
                key,
                div()
                    .id("meeting-engineering-evidence")
                    .scene_probe("meeting-engineering-evidence")
                    .track_focus(focus)
                    .role(Role::Group)
                    .aria_label("Evidence and project sources")
                    .child(header)
                    .into_any_element(),
            ),
        );
        return pane(panel, left, false, p, window, cx).into_any_element();
    }
    let available = width - 14.;
    let position = edge(available, reader.split.get());
    let split = resize_bar(reader, available, position, p);
    let drag = reader.dragging.clone();
    let release = drag.clone();
    let outside = drag.clone();
    let ratio = reader.split.clone();
    let left = pane(panel, left, false, p, window, cx)
        .flex_none()
        .w(px(position));
    let right = pane(panel, right, true, p, window, cx);
    div()
        .id("meeting-engineering-panes")
        .flex()
        .flex_1()
        .min_w_0()
        .min_h_0()
        .w_full()
        .child(left)
        .child(split)
        .child(right)
        .on_mouse_move(move |event, window, cx| {
            if let Some((start, before)) = drag.get() {
                if !event.dragging() {
                    drag.set(None);
                    return;
                }
                let position = edge(
                    available,
                    Some((before + f32::from(event.position.x) - start) / available),
                );
                ratio.set(Some(position / available));
                window.refresh();
                cx.stop_propagation();
            }
        })
        .on_mouse_up(MouseButton::Left, move |_, _, _| release.set(None))
        .on_mouse_up_out(MouseButton::Left, move |_, _, _| outside.set(None))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn narrow_reviews_stack_and_the_divider_never_hides_either_side() {
        assert!(stacked(799.));
        assert!(!stacked(800.));
        for width in [786., 1050., 1320.] {
            assert_eq!(edge(width, Some(-1.)), 308.);
            assert_eq!(width - edge(width, Some(2.)), 348.);
            assert_eq!(edge(width, None), width * 0.42);
        }
    }
}
