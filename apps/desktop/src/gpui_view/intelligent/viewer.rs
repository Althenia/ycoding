use std::{cell::Cell, rc::Rc};

use gpui::{
    AnyElement, App, FocusHandle, Pixels, Role, Window, anchored, canvas, deferred, div, point,
    prelude::*, px,
};

use super::BlockView;
use crate::{
    gpui_host::{motion, shell},
    gpui_view::SceneProbe,
    view::safe_text,
};

pub(super) struct Viewer {
    pub opener: FocusHandle,
    pub scene: FocusHandle,
    dialog: FocusHandle,
    height: Cell<Pixels>,
    open: Cell<bool>,
    returned: Cell<bool>,
}

impl Viewer {
    pub fn for_answer(key: &str, window: &mut Window, cx: &mut App) -> Rc<Self> {
        window
            .use_keyed_state(format!("viewer-state-{key}"), cx, |_, cx| {
                Rc::new(Self {
                    opener: cx.focus_handle().tab_stop(true),
                    scene: cx.focus_handle().tab_stop(true),
                    dialog: cx.focus_handle(),
                    height: Cell::default(),
                    open: Cell::default(),
                    returned: Cell::default(),
                })
            })
            .read(cx)
            .clone()
    }

    pub fn width(window: &Window) -> Pixels {
        (window.viewport_size().width * 0.96).min(px(1500.))
    }

    pub fn present(
        self: Rc<Self>,
        view: &BlockView,
        card: AnyElement,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        let open = view.store.expanded(&view.key);
        if self.open.replace(open) != open {
            self.returned.set(!open);
            if !open && view.store.0.borrow_mut().drags.remove(&view.key).is_some() {
                window.release_pointer();
            }
            window.focus(if open { &self.scene } else { &self.opener }, cx);
        }
        let slot = div().relative().w_full().min_w_0();
        if !open {
            let returned = self.returned.get();
            let slot = slot.child(card).child(
                canvas(
                    move |bounds, _, _| self.height.set(bounds.size.height),
                    |_, (), _, _| {},
                )
                .absolute()
                .inset_0(),
            );
            return if returned {
                motion::view_in(slot, format!("viewer-return-{}", view.key), (0., 10.), true)
            } else {
                slot.into_any_element()
            };
        }
        let key = view.key.clone();
        let store = view.store.clone();
        let dialog = self.dialog.clone();
        let scene = self.scene.clone();
        let viewport = window.viewport_size();
        let panel_id = format!("viewer-dialog-{key}");
        let panel = div()
            .id(panel_id.clone())
            .scene_probe(&panel_id)
            .debug_selector(move || panel_id)
            .role(Role::Dialog)
            .aria_label(format!(
                "{} · Expanded viewer",
                safe_text(&view.block.spec.title)
            ))
            .track_focus(&dialog)
            .tab_group()
            .occlude()
            .w(Self::width(window))
            .h(viewport.height * 0.96)
            .flex_none()
            .overflow_y_scroll()
            .capture_key_down(move |event, window, cx| {
                if event.keystroke.key == "tab" {
                    if event.keystroke.modifiers.shift {
                        window.focus_prev(cx);
                    } else {
                        window.focus_next(cx);
                    }
                    if !dialog.contains_focused(window, cx) {
                        window.focus(&scene, cx);
                    }
                    cx.stop_propagation();
                }
            })
            .on_key_down(move |event, _, cx| {
                if event.keystroke.key == "escape" && !event.keystroke.modifiers.modified() {
                    if !event.is_held && store.expanded(&key) {
                        store.toggle_expanded(&key);
                        cx.refresh_windows();
                    }
                    cx.stop_propagation();
                }
            })
            .child(card);
        let store = view.store.clone();
        let key = view.key.clone();
        let scrim = div()
            .id(format!("viewer-scrim-{key}"))
            .absolute()
            .inset_0()
            .bg(shell::alpha(view.palette.terminal, 0.85))
            .on_click(move |_, _, cx| {
                if store.expanded(&key) {
                    store.toggle_expanded(&key);
                    cx.refresh_windows();
                }
                cx.stop_propagation();
            });
        let overlay = div()
            .relative()
            .w(viewport.width)
            .h(viewport.height)
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .occlude()
            .on_scroll(|_, _, cx| cx.stop_propagation())
            .child(scrim)
            .child(motion::view_in(
                panel,
                format!("viewer-in-{}", view.key),
                (0., 10.),
                true,
            ));
        slot.h(self.height.get())
            .flex_none()
            .overflow_hidden()
            .child(
                deferred(
                    anchored()
                        .position(point(px(0.), px(0.)))
                        .snap_to_window()
                        .child(overlay),
                )
                .with_priority(2),
            )
            .into_any_element()
    }
}
