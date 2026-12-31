use std::{cell::Cell, rc::Rc};

use gpui::{
    AnyElement, App, FocusHandle, Pixels, Role, Window, anchored, canvas, deferred, div, point,
    prelude::*, px,
};

use super::{BlockView, Store};
use crate::{
    gpui_host::{motion, shell},
    gpui_view::{SceneProbe, action_button_with_context},
    presentation::ShellPalette,
    view::safe_text,
};

struct Frame<'a> {
    store: &'a Store,
    key: &'a str,
    title: String,
    palette: ShellPalette,
}

#[derive(IntoElement)]
pub(in crate::gpui_view) struct Original {
    pub store: Store,
    pub key: String,
    pub image: std::sync::Arc<gpui::Image>,
    pub label: String,
    pub palette: ShellPalette,
    pub size: (u32, u32),
}

impl gpui::RenderOnce for Original {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let viewer = Viewer::for_answer(&self.key, window, cx);
        let palette = self.palette;
        let store = self.store.clone();
        let key = self.key.clone();
        let open = store.expanded(&key);
        let toggle = Rc::new(move |cx: &mut App| {
            if store.expanded(&key) == open {
                store.toggle_expanded(&key);
                cx.refresh_windows();
            }
        });
        let title = format!("Image: {}", self.label);
        let picture = gpui::img(self.image)
            .object_fit(gpui::ObjectFit::Contain)
            .with_fallback(|| div().child("Image unavailable").into_any_element());
        let card = if open {
            let body = gpui::div()
                .id("generated-original")
                .scene_probe("generated-original")
                .debug_selector(|| "generated-original".into())
                .role(Role::Image)
                .aria_label(title.clone())
                .flex()
                .items_center()
                .justify_center()
                .min_h_0()
                .flex_1()
                .child(
                    picture
                        .size_full()
                        .max_w(px(self.size.0 as f32))
                        .max_h(px(self.size.1 as f32)),
                );
            div()
                .size_full()
                .flex()
                .flex_col()
                .p_3()
                .gap_2()
                .bg(gpui::rgb(palette.sheet))
                .text_color(gpui::rgb(palette.ink))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .child(div().min_w_0().truncate().child(title.clone()))
                        .child(
                            shell::text_action(
                                action_button_with_context(
                                    "generated-original-close".into(),
                                    "Close",
                                    "Close image".into(),
                                    None,
                                    toggle,
                                ),
                                palette,
                            )
                            .flex_none()
                            .track_focus(&viewer.scene),
                        ),
                )
                .child(body)
                .into_any_element()
        } else {
            action_button_with_context(
                self.key.clone(),
                picture.size_full(),
                format!("Open image {}", self.label),
                None,
                toggle,
            )
            .track_focus(&viewer.opener)
            .flex()
            .w(px(160.))
            .h(px(120.))
            .p_0()
            .overflow_hidden()
            .bg(gpui::rgb(palette.recess))
            .into_any_element()
        };
        viewer.frame(
            Frame {
                store: &self.store,
                key: &self.key,
                title,
                palette,
            },
            card,
            window,
            cx,
        )
    }
}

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
        self.frame(
            Frame {
                store: &view.store,
                key: &view.key,
                title: format!("{} · Expanded viewer", safe_text(&view.block.spec.title)),
                palette: view.palette,
            },
            card,
            window,
            cx,
        )
    }

    fn frame(
        self: Rc<Self>,
        view: Frame<'_>,
        card: AnyElement,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        let open = view.store.expanded(view.key);
        if self.open.replace(open) != open {
            self.returned.set(!open);
            if !open && view.store.0.borrow_mut().drags.remove(view.key).is_some() {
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
        let key = view.key.to_owned();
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
            .aria_label(view.title)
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
        let key = view.key.to_owned();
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
