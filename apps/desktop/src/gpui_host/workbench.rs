use std::cell::Cell;

use gpui::{
    CursorStyle, DispatchPhase, DisplayId, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, Pixels, point,
};

use super::*;
use crate::{
    companion::Tab,
    presentation::ShellPalette,
    workbench::{self as model, Command, Edge, Frame, Handle, Op, PanelId},
};

const FOOTER_ESTIMATE: f32 = 32.;
const GRIP: f32 = 6.;
const CORNER: f32 = 12.;

pub(super) fn fallback_workbench_height(
    viewport_width: f32,
    viewport_height: f32,
    show_ops_nav: bool,
) -> f32 {
    let top = crate::presentation::shell_header_height(viewport_width)
        + if show_ops_nav {
            shell::ops_nav_height(viewport_width)
        } else {
            0.
        };
    (viewport_height - top - FOOTER_ESTIMATE).max(0.)
}

pub(super) struct Bench {
    pub(super) state: model::Workbench,
    store: model::Store,
    scope: model::Scope,
    area: Rc<Cell<Bounds<Pixels>>>,
    splitter_focus: std::cell::OnceCell<FocusHandle>,
    normal_bounds: Option<model::Rect>,
    pub(super) menu: Option<PanelId>,
}

pub(super) fn scope(state: &State, meeting: bool) -> model::Scope {
    model::Scope {
        profile: match state.connection.mode {
            Some(Mode::Own) => "own",
            Some(Mode::Shared) => "shared",
            None => "unselected",
        }
        .into(),
        workbench: if meeting { "meeting" } else { "main" }.into(),
    }
}

fn tab_name(tab: Tab) -> &'static str {
    match tab {
        Tab::Activity => "activity",
        Tab::Review => "review",
        Tab::Running => "running",
        Tab::Changes => "changes",
        Tab::Context => "context",
    }
}

fn tab_named(name: &str) -> Option<Tab> {
    Tab::tabs(true)
        .into_iter()
        .find(|tab| tab_name(*tab) == name)
}

fn stored(store: &model::Store, scope: &model::Scope) -> Option<model::Layout> {
    let mut layout = store.layout(scope)?;
    layout.sanitize(|tab| tab_named(tab).is_some());
    Some(layout)
}

fn rect(bounds: Bounds<Pixels>) -> model::Rect {
    model::Rect {
        x: f32::from(bounds.origin.x),
        y: f32::from(bounds.origin.y),
        width: f32::from(bounds.size.width),
        height: f32::from(bounds.size.height),
    }
}

pub(super) fn content_rect(window: &Window) -> model::Rect {
    let frame = window.bounds();
    let content = window.viewport_size();
    model::Rect {
        x: f32::from(frame.origin.x),
        y: f32::from(frame.origin.y),
        width: f32::from(content.width),
        height: f32::from(content.height),
    }
}

fn panel_key(id: PanelId) -> &'static str {
    match id {
        PanelId::Sessions => "sessions",
        PanelId::Companion => "inspector",
    }
}

fn store_path(layout: &std::path::Path) -> PathBuf {
    layout.with_file_name("workbench.json")
}

pub(super) fn window_options(
    layout: &std::path::Path,
    name: &str,
    default: model::Size,
    cx: &App,
) -> (WindowBounds, Option<DisplayId>) {
    let (store, _) = model::Store::open(store_path(layout));
    let primary = cx.primary_display().map(|display| display.id());
    let mut displays = cx.displays();
    displays.sort_by_key(|display| Some(display.id()) != primary);
    let uuid =
        |display: &Rc<dyn gpui::PlatformDisplay>| display.uuid().ok().map(|uuid| uuid.to_string());
    let described = displays
        .iter()
        .map(|display| model::Display {
            id: uuid(display),
            usable: rect(display.visible_bounds()),
        })
        .collect::<Vec<_>>();
    let placed = model::restore_window(store.window(name).as_ref(), &described, default);
    let display = displays
        .iter()
        .find(|display| placed.display.is_some() && uuid(display) == placed.display)
        .map(|display| display.id());
    let bounds = Bounds {
        origin: point(px(placed.bounds.x), px(placed.bounds.y)),
        size: size(px(placed.bounds.width), px(placed.bounds.height)),
    };
    (
        if placed.maximized {
            WindowBounds::Maximized(bounds)
        } else {
            WindowBounds::Windowed(bounds)
        },
        display,
    )
}

pub(super) fn persist_window(
    layout: &std::path::Path,
    name: &str,
    normal: Option<model::Rect>,
    window: &Window,
    cx: &App,
) -> Result<(), &'static str> {
    let (mut store, _) = model::Store::open(store_path(layout));
    store.save_window(
        name,
        &model::WindowState {
            bounds: normal.unwrap_or_else(|| content_rect(window)),
            display: window
                .display(cx)
                .and_then(|display| display.uuid().ok())
                .map(|uuid| uuid.to_string()),
            maximized: window.is_maximized(),
        },
    )
}

pub(super) fn minimum_window() -> gpui::Size<Pixels> {
    size(px(model::MIN_WINDOW.width), px(model::MIN_WINDOW.height))
}

impl Bench {
    pub(super) fn load(
        layout: &std::path::Path,
        scope: model::Scope,
        companion_open: bool,
    ) -> Self {
        let (store, _) = model::Store::open(store_path(layout));
        let layout =
            stored(&store, &scope).unwrap_or_else(|| model::Layout::migrated(companion_open));
        Self {
            state: model::Workbench::new(layout),
            store,
            scope,
            area: Rc::default(),
            splitter_focus: std::cell::OnceCell::new(),
            normal_bounds: None,
            menu: None,
        }
    }

    pub(super) fn companion_tab(&self) -> Option<Tab> {
        self.state
            .layout
            .companion
            .tab
            .as_deref()
            .and_then(tab_named)
    }

    pub(super) fn pointer_gesture(&self) -> bool {
        self.state.gesture().is_some() && !self.state.keyboard()
    }
}

impl Desktop {
    pub(super) fn workbench_area(&self, window: &Window) -> model::Size {
        let viewport = window.viewport_size();
        let measured = self.workbench.area.get().size;
        model::Size {
            width: f32::from(viewport.width),
            height: if measured.height > px(0.) {
                f32::from(measured.height)
            } else {
                fallback_workbench_height(
                    f32::from(viewport.width),
                    f32::from(viewport.height),
                    self.shows_ops_nav(),
                )
            },
        }
    }

    fn workbench_point(&self, position: gpui::Point<Pixels>) -> model::Point {
        let origin = self.workbench.area.get().origin;
        model::Point {
            x: f32::from(position.x - origin.x),
            y: f32::from(position.y - origin.y),
        }
    }

    pub(super) fn workbench_frames(
        &self,
        window: &Window,
        sessions: bool,
        companion: bool,
    ) -> [Option<Frame>; 2] {
        let area = self.workbench_area(window);
        let mut layout = self.workbench.state.shown(area);
        layout.sessions.open = sessions;
        layout.companion.open = companion;
        let mut frames = layout.frames(area);
        if let Some(frame) = &mut frames[1]
            && (self.companion_full_changes() || self.companion_page())
        {
            *frame = Frame {
                rect: model::Rect::of(area),
                dock: None,
                overlay: true,
                collapsed: false,
                expanded: true,
            };
        }
        frames
    }

    pub(super) fn shown_frames(&self, window: &Window) -> [Option<Frame>; 2] {
        let chat = super::shell::chat_page_shown(
            self.state.page,
            self.system.is_some(),
            self.management_console.open.is_some(),
        ) && self.chrome_proposal.is_none();
        let in_meeting = self.meeting.is_some();
        let room_open = in_meeting && self.meeting_shows_room();
        self.workbench_frames(
            window,
            chat && !in_meeting
                && self.atelier_workspace()
                && self.reading.left
                && !self.atelier_switcher,
            chat && if in_meeting {
                room_open && self.companion.state.open
            } else {
                self.quick_panel.is_some()
                    || self.companion.state.open
                    || self.companion.reading && !self.state.project_panel
            },
        )
    }

    pub(super) fn companion_docked(&self, window: &Window) -> bool {
        self.workbench_frames(window, false, true)[1]
            .is_some_and(|frame| frame.dock.is_some() && !frame.overlay)
    }

    fn pull_live_panels(&mut self) -> bool {
        let tab = Some(tab_name(self.companion.state.tab).to_owned());
        let layout = &mut self.workbench.state.layout;
        let before = layout.clone();
        layout.sessions.open = self.reading.left;
        layout.companion.open = self.companion.state.open;
        layout.companion.tab = tab;
        *layout != before
    }

    pub(super) fn sync_workbench(&mut self) {
        let scope = scope(&self.state, self.meeting.is_some());
        if scope != self.workbench.scope {
            if let Some(layout) = stored(&self.workbench.store, &scope) {
                self.workbench.state = model::Workbench::new(layout);
            }
            self.workbench.scope = scope;
        }
        if self.pull_live_panels() {
            self.save_workbench();
        }
    }

    fn save_workbench(&mut self) {
        if let Err(error) = self
            .workbench
            .store
            .save_layout(&self.workbench.scope, &self.workbench.state.layout)
        {
            self.notice = Some(error.into());
        }
    }

    fn apply_workbench_panels(&mut self, window: &mut Window, cx: &mut Context<Root>) {
        let layout = &self.workbench.state.layout;
        let (sessions, companion) = (layout.sessions.open, layout.companion.open);
        if sessions != self.reading.left {
            self.reading_action(reading::Action::Left, window, cx);
        }
        if companion != self.companion.state.open {
            let action = if companion {
                companion::Action::Show(self.workbench.companion_tab().unwrap_or_default())
            } else {
                companion::Action::Close
            };
            self.handle_companion(action, window, cx);
        }
    }

    pub(super) fn workbench_command(
        &mut self,
        command: Command,
        window: &mut Window,
        cx: &mut Context<Root>,
    ) {
        let area = self.workbench_area(window);
        self.workbench.menu = None;
        self.pull_live_panels();
        if self.quick_panel.is_some() {
            self.workbench.state.layout.companion.open = true;
        }
        let changed = self.workbench.state.apply(command, area);
        if self.quick_panel.is_some() {
            if !self.workbench.state.layout.companion.open {
                self.quick_panel = None;
            }
            self.workbench.state.layout.companion.open = self.companion.state.open;
        }
        if self.workbench.state.keyboard() {
            window.focus(&self.focus, cx);
        }
        if changed {
            self.apply_workbench_panels(window, cx);
            self.save_workbench();
        }
    }

    pub(super) fn workbench_menu(&mut self, panel: Option<PanelId>) {
        self.workbench.menu = panel.filter(|panel| self.workbench.menu != Some(*panel));
    }

    pub(super) fn workbench_key(&mut self, key: &str, window: &mut Window, cx: &mut Context<Root>) {
        match key {
            "ArrowLeft" => self.workbench.state.nudge(-1, 0),
            "ArrowRight" => self.workbench.state.nudge(1, 0),
            "ArrowUp" => self.workbench.state.nudge(0, -1),
            "ArrowDown" => self.workbench.state.nudge(0, 1),
            "Enter" => self.finish_workbench(window, cx),
            "Escape" => self.workbench.state.cancel(),
            _ => {}
        }
    }

    fn finish_workbench(&mut self, window: &mut Window, cx: &mut Context<Root>) {
        let area = self.workbench_area(window);
        if self.workbench.state.finish(area).is_some() {
            self.apply_workbench_panels(window, cx);
            self.save_workbench();
        }
    }

    fn nudge_companion_divider(&mut self, columns: i32, window: &Window, cx: &mut Context<Root>) {
        let area = self.workbench_area(window);
        if self.workbench.state.nudge_companion_divider(columns, area) {
            self.save_workbench();
            cx.notify();
        }
    }

    pub(super) fn track_window_bounds(&mut self, window: &Window) {
        if !window.is_maximized() && !window.is_fullscreen() {
            self.workbench.normal_bounds = Some(content_rect(window));
        }
    }

    pub(super) fn save_window_state(&mut self, window: &Window, cx: &App) {
        self.pull_live_panels();
        self.save_workbench();
        if let Err(error) = persist_window(
            &self.layout_path,
            &self.workbench.scope.workbench,
            self.workbench.normal_bounds,
            window,
            cx,
        ) {
            self.notice = Some(error.into());
        }
    }

    pub(super) fn workbench_view(
        &self,
        content: AnyElement,
        panels: [Option<(Frame, AnyElement)>; 2],
        palette: ShellPalette,
        window: &Window,
        cx: &mut Context<Root>,
    ) -> AnyElement {
        let inset = |edge: Edge| {
            panels
                .iter()
                .flatten()
                .filter(|(frame, _)| frame.dock == Some(edge) && !frame.overlay)
                .map(|(frame, _)| match edge {
                    Edge::Bottom => frame.rect.height,
                    Edge::Left | Edge::Right => frame.rect.width,
                })
                .sum::<f32>()
        };
        let (left, right, bottom) = (inset(Edge::Left), inset(Edge::Right), inset(Edge::Bottom));
        let area = self.workbench.area.clone();
        let mut view = div()
            .id("workbench")
            .scene_probe("workbench-area")
            .relative()
            .flex()
            .flex_1()
            .size_full()
            .min_h_0()
            .min_w_0()
            .child(
                gpui::canvas(
                    move |bounds, window, _| {
                        if area.replace(bounds) != bounds {
                            window.request_animation_frame();
                        }
                    },
                    |_, (), _, _| {},
                )
                .absolute()
                .inset_0(),
            )
            .child(
                div()
                    .absolute()
                    .top_0()
                    .left(px(left))
                    .right(px(right))
                    .bottom(px(bottom))
                    .flex()
                    .flex_col()
                    .min_h_0()
                    .min_w_0()
                    .child(content),
            );
        for (id, panel) in PanelId::ALL.into_iter().zip(panels) {
            if let Some((frame, body)) = panel {
                view = view.child(self.panel_frame(id, frame, body, palette, cx));
            }
        }
        if let Some((_, target, shown)) = self.workbench.state.preview(self.workbench_area(window))
        {
            let label = match target {
                model::Target::Dock(edge) => format!("Drop to dock {}", edge.label()),
                model::Target::Float(_) => "Drop to float here".into(),
            };
            view = view.child(
                div()
                    .scene_probe("workbench-drop-preview")
                    .absolute()
                    .left(px(shown.x))
                    .top(px(shown.y))
                    .w(px(shown.width))
                    .h(px(shown.height))
                    .rounded(px(8.))
                    .border_2()
                    .border_color(rgb(palette.accent_graphic))
                    .bg(gpui::rgba((palette.accent_graphic << 8) | 0x29))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_color(rgb(palette.ink))
                    .child(label),
            );
        }
        if self.workbench.pointer_gesture() {
            view = view.child(self.pointer_tracking(cx));
        }
        view.into_any_element()
    }

    fn pointer_tracking(&self, cx: &mut Context<Root>) -> impl IntoElement {
        let entity = cx.entity().downgrade();
        gpui::canvas(
            |_, _, _| (),
            move |_, (), window, _| {
                let moving = entity.clone();
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                    if phase != DispatchPhase::Bubble {
                        return;
                    }
                    let _ = moving.update(cx, |root, cx| {
                        if let Some(desktop) = &mut root.0 {
                            let point = desktop.workbench_point(event.position);
                            desktop.workbench.state.drag_to(point);
                            cx.notify();
                        }
                    });
                });
                let releasing = entity.clone();
                window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
                    if phase != DispatchPhase::Bubble || event.button != MouseButton::Left {
                        return;
                    }
                    let _ = releasing.update(cx, |root, cx| {
                        if let Some(desktop) = &mut root.0 {
                            let point = desktop.workbench_point(event.position);
                            desktop.workbench.state.drag_to(point);
                            desktop.finish_workbench(window, cx);
                            cx.notify();
                        }
                    });
                });
            },
        )
        .absolute()
        .size_0()
    }

    fn workbench_control(
        &self,
        id: PanelId,
        key: &str,
        text: &str,
        label: String,
        action: Action,
        palette: ShellPalette,
    ) -> gpui::Stateful<Div> {
        let tx = self.sender.clone();
        gpui_view::action_button(
            format!("workbench-{}-{key}", panel_key(id)),
            text.into(),
            label.clone(),
            None,
            Rc::new(move || {
                let _ = tx.try_send(action.clone());
            }),
        )
        .tooltip(icons::hint(&label, palette))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .min_w(px(28.))
        .h(px(28.))
        .px_1()
        .py_0()
        .text_size(px(12.))
    }

    fn panel_header(
        &self,
        id: PanelId,
        frame: Frame,
        palette: ShellPalette,
        cx: &mut Context<Root>,
    ) -> Div {
        let quick = id == PanelId::Companion && self.quick_panel.is_some();
        let dock_title = if id != PanelId::Companion {
            None
        } else if let Some(kind) = self.quick_panel {
            Some(kind.title())
        } else if self.companion.usage_dock.is_some() {
            Some("Usage")
        } else if let (Tab::Changes, Some(screen)) =
            (self.visible_companion_tab(), self.files_panel.active)
        {
            Some(screen.panel_title())
        } else {
            Some(self.visible_companion_tab().label())
        };
        let title = dock_title.unwrap_or_else(|| id.label());
        let menu = self
            .workbench_control(
                id,
                "menu",
                "⋯",
                format!("{title} panel layout"),
                Action::WorkbenchMenu(Some(id)),
                palette,
            )
            .aria_expanded(self.workbench.menu == Some(id));
        if frame.collapsed && matches!(frame.dock, Some(Edge::Left | Edge::Right)) {
            return div()
                .flex()
                .flex_col()
                .items_center()
                .py_1()
                .size_full()
                .child(menu);
        }
        let grip = div()
            .id(("workbench-grip", id as usize))
            .scene_probe(&format!("workbench-{}-header", panel_key(id)))
            .flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .items_center()
            .cursor(CursorStyle::OpenHand)
            .child(if dock_title.is_some() {
                div()
                    .truncate()
                    .text_size(px(19.))
                    .line_height(px(23.))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(rgb(palette.ink))
                    .child(title)
            } else {
                shell::mono()
                    .truncate()
                    .text_size(px(11.))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(rgb(palette.secondary_ink))
                    .child(title.to_uppercase())
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |root, event: &MouseDownEvent, window, cx| {
                    if let Some(desktop) = &mut root.0 {
                        let area = desktop.workbench_area(window);
                        let point = desktop.workbench_point(event.position);
                        desktop.workbench.state.begin_move(id, point, area);
                        cx.stop_propagation();
                        cx.notify();
                    }
                }),
            );
        div()
            .scene_probe(&format!("workbench-{}-bar", panel_key(id)))
            .flex()
            .flex_none()
            .items_center()
            .gap_1()
            .h(px(if dock_title.is_some() && !frame.collapsed {
                64.
            } else {
                model::HEADER
            }))
            .px_2()
            .when(dock_title.is_some(), |bar| bar.pl(px(21.)).pr(px(17.)))
            .border_b_1()
            .border_color(rgb(palette.divider))
            .child(grip)
            .when(id == PanelId::Sessions, |bar| {
                bar.child(self.sessions_actions(palette))
            })
            .when(
                id == PanelId::Companion
                    && !frame.collapsed
                    && !frame.expanded
                    && matches!(frame.dock, Some(Edge::Left | Edge::Right)),
                |bar| {
                    let icon = if frame.dock == Some(Edge::Left) {
                        "⇥"
                    } else {
                        "⇤"
                    };
                    bar.child(self.workbench_control(
                        id,
                        "flip",
                        icon,
                        "Move panel to the other side".into(),
                        Action::Workbench(Command::Panel(id, Op::Flip)),
                        palette,
                    ))
                },
            )
            .child(menu)
            .when(quick, |bar| {
                bar.child(self.workbench_control(
                    id,
                    "close",
                    "×",
                    "Close panel".into(),
                    Action::Companion(companion::Action::Close),
                    palette,
                ))
            })
    }

    fn panel_menu_sheet(
        &self,
        id: PanelId,
        frame: Frame,
        palette: ShellPalette,
    ) -> gpui::Stateful<Div> {
        let title = id.label();
        let (size_text, size_op) = if frame.expanded {
            ("Restore size", Op::Restore)
        } else {
            ("Expand to work area", Op::Expand)
        };
        let collapse = if frame.collapsed {
            "Show contents"
        } else {
            "Collapse"
        };
        let mut sheet = div()
            .id(("workbench-menu", id as usize))
            .scene_probe(&format!("workbench-{}-menu", panel_key(id)))
            .absolute()
            .top(px(model::HEADER))
            .right(px(4.))
            .w(px(220.))
            .max_h(px(360.))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_1()
            .p_2()
            .rounded(px(8.))
            .occlude()
            .bg(rgb(palette.sheet))
            .shadow(shell::lifted(palette))
            .role(Role::Menu)
            .aria_label(format!("{title} panel layout"));
        let entries = [
            (collapse, Op::Collapse),
            (size_text, size_op),
            ("Dock left", Op::Dock(Edge::Left)),
            ("Dock right", Op::Dock(Edge::Right)),
            ("Dock bottom", Op::Dock(Edge::Bottom)),
            ("Float", Op::Float),
            ("Move with keyboard", Op::Move),
            ("Resize with keyboard", Op::Resize),
            ("Close panel", Op::Close),
        ];
        for (index, (text, op)) in entries.into_iter().enumerate() {
            sheet = sheet.child(
                self.workbench_control(
                    id,
                    &format!("menu-{index}"),
                    text,
                    format!("{text}: {title} panel"),
                    Action::Workbench(Command::Panel(id, op)),
                    palette,
                )
                .justify_start(),
            );
        }
        sheet.child(
            self.workbench_control(
                id,
                "menu-reset",
                "Reset workbench layout",
                "Reset workbench layout".into(),
                Action::Workbench(Command::Reset),
                palette,
            )
            .justify_start(),
        )
    }

    fn resize_handles(
        &self,
        id: PanelId,
        frame: Frame,
        palette: ShellPalette,
        cx: &mut Context<Root>,
    ) -> Vec<AnyElement> {
        if frame.collapsed
            || frame.expanded
            || (id == PanelId::Companion && frame.overlay && frame.dock.is_some())
        {
            return Vec::new();
        }
        let handles = if frame.dock.is_some() {
            vec![Handle::Divider]
        } else {
            Handle::EDGES.to_vec()
        };
        handles
            .into_iter()
            .enumerate()
            .map(|(index, handle)| {
                let companion_divider = id == PanelId::Companion
                    && handle == Handle::Divider
                    && matches!(frame.dock, Some(Edge::Left | Edge::Right));
                let divider_width = if companion_divider { 9. } else { GRIP };
                let divider_offset = if companion_divider { -4. } else { 0. };
                let base = div()
                    .id(("workbench-handle", id as usize * 16 + index))
                    .absolute()
                    .occlude();
                let placed = match (handle, frame.dock) {
                    (Handle::Divider, Some(Edge::Left)) => base
                        .top_0()
                        .bottom_0()
                        .right(px(divider_offset))
                        .w(px(divider_width))
                        .cursor(CursorStyle::ResizeColumn),
                    (Handle::Divider, Some(Edge::Right)) => base
                        .top_0()
                        .bottom_0()
                        .left(px(divider_offset))
                        .w(px(divider_width))
                        .cursor(CursorStyle::ResizeColumn),
                    (Handle::Divider, _) => base
                        .top_0()
                        .left_0()
                        .right_0()
                        .h(px(GRIP))
                        .cursor(CursorStyle::ResizeRow),
                    (Handle::Left, _) => base
                        .left_0()
                        .top(px(CORNER))
                        .bottom(px(CORNER))
                        .w(px(GRIP))
                        .cursor(CursorStyle::ResizeLeftRight),
                    (Handle::Right, _) => base
                        .right_0()
                        .top(px(CORNER))
                        .bottom(px(CORNER))
                        .w(px(GRIP))
                        .cursor(CursorStyle::ResizeLeftRight),
                    (Handle::Top, _) => base
                        .top_0()
                        .left(px(CORNER))
                        .right(px(CORNER))
                        .h(px(GRIP))
                        .cursor(CursorStyle::ResizeUpDown),
                    (Handle::Bottom, _) => base
                        .bottom_0()
                        .left(px(CORNER))
                        .right(px(CORNER))
                        .h(px(GRIP))
                        .cursor(CursorStyle::ResizeUpDown),
                    (Handle::TopLeft, _) => base
                        .top_0()
                        .left_0()
                        .size(px(CORNER))
                        .cursor(CursorStyle::ResizeUpLeftDownRight),
                    (Handle::BottomRight, _) => base
                        .bottom_0()
                        .right_0()
                        .size(px(CORNER))
                        .cursor(CursorStyle::ResizeUpLeftDownRight),
                    (Handle::TopRight, _) => base
                        .top_0()
                        .right_0()
                        .size(px(CORNER))
                        .cursor(CursorStyle::ResizeUpRightDownLeft),
                    (Handle::BottomLeft, _) => base
                        .bottom_0()
                        .left_0()
                        .size(px(CORNER))
                        .cursor(CursorStyle::ResizeUpRightDownLeft),
                };
                let placed = if companion_divider {
                    let focus = self
                        .workbench
                        .splitter_focus
                        .get_or_init(|| cx.focus_handle().tab_stop(true))
                        .clone();
                    let active = matches!(
                        self.workbench.state.gesture(),
                        Some(model::Gesture::Resize {
                            panel: PanelId::Companion,
                            handle: Handle::Divider,
                            ..
                        })
                    );
                    let highlight = gpui::rgba((palette.accent_graphic << 8) | 0x55);
                    placed
                        .role(Role::Splitter)
                        .aria_label("Resize panel")
                        .track_focus(&focus)
                        .when(active, |el| el.bg(highlight))
                        .hover(move |style| style.bg(highlight))
                        .focus_visible(move |style| style.bg(highlight))
                        .on_key_down(cx.listener(|root, event: &gpui::KeyDownEvent, window, cx| {
                            if event.keystroke.modifiers.platform
                                || event.keystroke.modifiers.control
                                || event.keystroke.modifiers.alt
                            {
                                return;
                            }
                            let columns = match event.keystroke.key.as_str() {
                                "left" => -1,
                                "right" => 1,
                                _ => return,
                            };
                            if let Some(desktop) = &mut root.0 {
                                desktop.nudge_companion_divider(columns, window, cx);
                                cx.stop_propagation();
                            }
                        }))
                } else {
                    placed
                };
                placed
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |root, event: &MouseDownEvent, window, cx| {
                            if let Some(desktop) = &mut root.0 {
                                let area = desktop.workbench_area(window);
                                let point = desktop.workbench_point(event.position);
                                desktop
                                    .workbench
                                    .state
                                    .begin_resize(id, handle, point, area);
                                cx.stop_propagation();
                                cx.notify();
                            }
                        }),
                    )
                    .into_any_element()
            })
            .collect()
    }

    fn panel_frame(
        &self,
        id: PanelId,
        frame: Frame,
        body: AnyElement,
        palette: ShellPalette,
        cx: &mut Context<Root>,
    ) -> AnyElement {
        let shown = frame.rect;
        let from = match (frame.overlay, frame.dock) {
            (false, Some(Edge::Left)) => (-motion::PANEL_TRAVEL, 0.),
            (false, Some(Edge::Right)) => (motion::PANEL_TRAVEL, 0.),
            (false, Some(Edge::Bottom)) => (0., motion::PANEL_TRAVEL),
            _ => (0., motion::TRAVEL),
        };
        let panel = div()
            .id(("workbench-panel", id as usize))
            .scene_probe(&format!("workbench-{}", panel_key(id)))
            .absolute()
            .w(px(shown.width))
            .h(px(shown.height))
            .flex()
            .flex_col()
            .occlude()
            .bg(rgb(palette.sheet))
            .border_color(rgb(palette.divider))
            .when(frame.overlay && frame.dock.is_none(), |panel| {
                panel
                    .border_1()
                    .rounded(px(8.))
                    .shadow(shell::lifted(palette))
            })
            .when(frame.dock.is_some(), |panel| {
                let panel = match frame.dock {
                    Some(Edge::Left) => panel.border_r_1(),
                    Some(Edge::Right) => panel.border_l_1(),
                    _ => panel.border_t_1(),
                };
                if frame.overlay {
                    panel.shadow(shell::lifted(palette))
                } else {
                    panel
                }
            })
            .role(Role::Group)
            .aria_label(format!("{} panel", id.label()))
            .child(self.panel_header(id, frame, palette, cx))
            .when(!frame.collapsed, |panel| {
                panel.child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_h_0()
                        .min_w_0()
                        .overflow_hidden()
                        .child(body),
                )
            })
            .children(self.resize_handles(id, frame, palette, cx))
            .when(self.workbench.menu == Some(id), |panel| {
                panel.child(self.panel_menu_sheet(id, frame, palette))
            });
        motion::place_in(
            panel,
            ("workbench-enter", id as usize),
            (shown.x, shown.y),
            from,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::fallback_workbench_height;

    #[test]
    fn fallback_workbench_height_subtracts_global_chrome_and_footer() {
        assert_eq!(fallback_workbench_height(1363., 936., true), 788.);
        assert_eq!(fallback_workbench_height(1363., 936., false), 839.);
        assert_eq!(fallback_workbench_height(950., 816., true), 668.);
        assert_eq!(fallback_workbench_height(640., 480., true), 314.);
        assert_eq!(fallback_workbench_height(375., 812., true), 646.);
        assert_eq!(fallback_workbench_height(375., 100., true), 0.);
    }
}
