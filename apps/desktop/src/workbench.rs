use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

const VERSION: u32 = 1;
const FILE_MAX_BYTES: u64 = 262_144;
const DOCK_ZONE: f32 = 48.;
const STEP: f32 = 16.;
pub const HEADER: f32 = 40.;
pub const MIN_DOCK: f32 = 200.;
pub const DEFAULT_COMPANION_DOCK: f32 = 358.;
pub const MIN_COMPANION_DOCK: f32 = 304.;
pub const COMPANION_DOCK_CAP_RATIO: f32 = 0.45;
pub const COMPANION_OVERLAY_MAX_WIDTH: f32 = 394.;
pub const COMPANION_DOCK_MIN_WIDTH: f32 = 780.;
pub const COMPANION_RESIZE_STEP: f32 = 25.;
pub const MIN_CENTER: Size = Size {
    width: 180.,
    height: 200.,
};
pub const MIN_FLOAT: Size = Size {
    width: 200.,
    height: 160.,
};
pub const MIN_WINDOW: Size = Size {
    width: 480.,
    height: 360.,
};
pub const DEFAULT_WINDOW: Size = Size {
    width: 1360.,
    height: 860.,
};
pub const SAVE_FAILED: &str = "Layout changes will be lost when this window closes.";

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Size {
    pub width: f32,
    pub height: f32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Point {
    pub x: f32,
    pub y: f32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl Rect {
    pub fn of(area: Size) -> Self {
        Self {
            x: 0.,
            y: 0.,
            width: area.width,
            height: area.height,
        }
    }

    fn finite(self) -> bool {
        [self.x, self.y, self.width, self.height]
            .iter()
            .all(|value| value.is_finite())
    }

    fn at_least(self, minimum: Size) -> bool {
        self.finite() && self.width >= minimum.width && self.height >= minimum.height
    }

    fn right(self) -> f32 {
        self.x + self.width
    }

    fn bottom(self) -> f32 {
        self.y + self.height
    }

    fn constrain(self, within: Rect) -> Self {
        let width = self.width.min(within.width);
        let height = self.height.min(within.height);
        Self {
            x: self.x.clamp(within.x, within.right() - width),
            y: self.y.clamp(within.y, within.bottom() - height),
            width,
            height,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Edge {
    Left,
    Right,
    Bottom,
}

impl Edge {
    pub const ALL: [Self; 3] = [Self::Left, Self::Right, Self::Bottom];

    pub fn label(self) -> &'static str {
        match self {
            Self::Left => "left",
            Self::Right => "right",
            Self::Bottom => "bottom",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PanelId {
    Sessions,
    Companion,
}

impl PanelId {
    pub const ALL: [Self; 2] = [Self::Sessions, Self::Companion];

    pub fn label(self) -> &'static str {
        match self {
            Self::Sessions => "Sessions",
            Self::Companion => "Inspector",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Placement {
    Docked { edge: Edge },
    Floating,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct DockSizes {
    pub left: f32,
    pub right: f32,
    pub bottom: f32,
}

impl DockSizes {
    fn get(&self, edge: Edge) -> f32 {
        match edge {
            Edge::Left => self.left,
            Edge::Right => self.right,
            Edge::Bottom => self.bottom,
        }
    }

    fn set(&mut self, edge: Edge, size: f32) {
        match edge {
            Edge::Left => self.left = size,
            Edge::Right => self.right = size,
            Edge::Bottom => self.bottom = size,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Panel {
    pub open: bool,
    #[serde(default)]
    pub collapsed: bool,
    pub placement: Placement,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tab: Option<String>,
    pub dock: DockSizes,
    pub floating: Rect,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restore: Option<Rect>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Frame {
    pub rect: Rect,
    pub dock: Option<Edge>,
    pub overlay: bool,
    pub collapsed: bool,
    pub expanded: bool,
}

fn dock_extent(edge: Edge, bounds: Rect) -> (f32, f32) {
    match edge {
        Edge::Left | Edge::Right => (bounds.width, MIN_CENTER.width),
        Edge::Bottom => (bounds.height, MIN_CENTER.height),
    }
}

pub fn companion_dock_limits(window_width: f32) -> (f32, f32) {
    let cap = (window_width * COMPANION_DOCK_CAP_RATIO).max(MIN_COMPANION_DOCK);
    (MIN_COMPANION_DOCK, cap)
}

fn companion_side_frame(saved: f32, edge: Edge, bounds: Rect, rest: Rect) -> Frame {
    if bounds.width < COMPANION_DOCK_MIN_WIDTH {
        let width = bounds.width.min(COMPANION_OVERLAY_MAX_WIDTH);
        return Frame {
            rect: docked_rect(edge, width, bounds),
            dock: Some(edge),
            overlay: true,
            collapsed: false,
            expanded: false,
        };
    }
    let (min, max) = companion_dock_limits(bounds.width);
    let available = (rest.width - MIN_CENTER.width).max(0.);
    let size = saved.clamp(min, max);
    let (width, overlay, target) = if available >= min {
        (size.min(available), false, rest)
    } else {
        (bounds.width.min(COMPANION_OVERLAY_MAX_WIDTH), true, bounds)
    };
    Frame {
        rect: docked_rect(edge, width, target),
        dock: Some(edge),
        overlay,
        collapsed: false,
        expanded: false,
    }
}

fn sync_companion_side_width(panel: &mut Panel, target: Edge) {
    if !matches!(target, Edge::Left | Edge::Right) {
        return;
    }
    let width = match panel.placement {
        Placement::Docked {
            edge: current @ (Edge::Left | Edge::Right),
        } => panel.dock.get(current),
        _ => return,
    };
    panel.dock.left = width;
    panel.dock.right = width;
}

fn docked_rect(edge: Edge, size: f32, bounds: Rect) -> Rect {
    match edge {
        Edge::Left => Rect {
            width: size,
            ..bounds
        },
        Edge::Right => Rect {
            x: bounds.right() - size,
            width: size,
            ..bounds
        },
        Edge::Bottom => Rect {
            y: bounds.bottom() - size,
            height: size,
            ..bounds
        },
    }
}

impl Panel {
    pub fn frame(&self, area: Size) -> Option<Frame> {
        self.frame_in(Rect::of(area))
    }

    fn frame_in(&self, bounds: Rect) -> Option<Frame> {
        if !self.open {
            return None;
        }
        if self.restore.is_some() {
            return Some(Frame {
                rect: bounds,
                dock: None,
                overlay: true,
                collapsed: false,
                expanded: true,
            });
        }
        let collapsed = self.collapsed;
        Some(match self.placement {
            Placement::Floating => {
                let mut rect = self.floating.constrain(bounds);
                if collapsed {
                    rect.height = rect.height.min(HEADER);
                }
                Frame {
                    rect,
                    dock: None,
                    overlay: true,
                    collapsed,
                    expanded: false,
                }
            }
            Placement::Docked { edge } => {
                let (extent, room) = dock_extent(edge, bounds);
                let size = if collapsed {
                    HEADER
                } else {
                    self.dock.get(edge).min(extent - room).max(MIN_DOCK)
                }
                .min(extent);
                Frame {
                    rect: docked_rect(edge, size, bounds),
                    dock: Some(edge),
                    overlay: extent - size < room,
                    collapsed,
                    expanded: false,
                }
            }
        })
    }

    fn sanitize(&mut self, defaults: &Panel, valid_tab: &impl Fn(&str) -> bool) {
        for edge in Edge::ALL {
            let size = self.dock.get(edge);
            if !(size.is_finite() && size >= MIN_DOCK) {
                self.dock.set(edge, defaults.dock.get(edge));
            }
        }
        if !self.floating.at_least(MIN_FLOAT) {
            self.floating = defaults.floating;
        }
        if self.restore.is_some_and(|rect| !rect.finite()) {
            self.restore = None;
        }
        if self.tab.as_deref().is_some_and(|tab| !valid_tab(tab)) {
            self.tab = None;
        }
    }
}

pub fn center_width(width: f32, frames: &[Option<Frame>]) -> f32 {
    width
        - frames
            .iter()
            .flatten()
            .filter(|frame| matches!(frame.dock, Some(Edge::Left | Edge::Right)) && !frame.overlay)
            .map(|frame| frame.rect.width)
            .sum::<f32>()
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Layout {
    pub sessions: Panel,
    pub companion: Panel,
}

impl Default for Layout {
    fn default() -> Self {
        Self {
            sessions: Panel {
                open: false,
                collapsed: false,
                placement: Placement::Docked { edge: Edge::Left },
                tab: None,
                dock: DockSizes {
                    left: 248.,
                    right: 248.,
                    bottom: 240.,
                },
                floating: Rect {
                    x: 24.,
                    y: 24.,
                    width: 300.,
                    height: 520.,
                },
                restore: None,
            },
            companion: Panel {
                open: false,
                collapsed: false,
                placement: Placement::Docked { edge: Edge::Right },
                tab: None,
                dock: DockSizes {
                    left: DEFAULT_COMPANION_DOCK,
                    right: DEFAULT_COMPANION_DOCK,
                    bottom: 280.,
                },
                floating: Rect {
                    x: 24.,
                    y: 24.,
                    width: 360.,
                    height: 520.,
                },
                restore: None,
            },
        }
    }
}

impl Layout {
    pub fn migrated(companion_open: bool) -> Self {
        let mut layout = Self::default();
        layout.companion.open = companion_open;
        layout
    }

    pub fn panel(&self, id: PanelId) -> &Panel {
        match id {
            PanelId::Sessions => &self.sessions,
            PanelId::Companion => &self.companion,
        }
    }

    pub fn panel_mut(&mut self, id: PanelId) -> &mut Panel {
        match id {
            PanelId::Sessions => &mut self.sessions,
            PanelId::Companion => &mut self.companion,
        }
    }

    pub fn sanitize(&mut self, valid_tab: impl Fn(&str) -> bool) {
        let defaults = Self::default();
        self.sessions.sanitize(&defaults.sessions, &valid_tab);
        self.companion.sanitize(&defaults.companion, &valid_tab);
    }

    pub fn frames(&self, area: Size) -> [Option<Frame>; 2] {
        let bounds = Rect::of(area);
        let sessions = self.sessions.frame_in(bounds);
        let mut rest = bounds;
        if let Some(Frame {
            rect,
            dock: Some(edge),
            overlay: false,
            ..
        }) = sessions
        {
            match edge {
                Edge::Left => {
                    rest.x += rect.width;
                    rest.width -= rect.width;
                }
                Edge::Right => rest.width -= rect.width,
                Edge::Bottom => rest.height -= rect.height,
            }
        }
        let companion = match self.companion.placement {
            Placement::Docked {
                edge: edge @ (Edge::Left | Edge::Right),
            } if self.companion.restore.is_none()
                && self.companion.open
                && !self.companion.collapsed =>
            {
                Some(companion_side_frame(
                    self.companion.dock.get(edge),
                    edge,
                    bounds,
                    rest,
                ))
            }
            Placement::Docked { .. } if self.companion.restore.is_none() => {
                self.companion.frame_in(rest)
            }
            _ => self.companion.frame_in(bounds),
        };
        [sessions, companion]
    }

    pub fn frame(&self, id: PanelId, area: Size) -> Option<Frame> {
        self.frames(area)[id as usize]
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Handle {
    Left,
    Right,
    Top,
    Bottom,
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
    Divider,
}

impl Handle {
    pub const EDGES: [Self; 8] = [
        Self::Left,
        Self::Right,
        Self::Top,
        Self::Bottom,
        Self::TopLeft,
        Self::TopRight,
        Self::BottomLeft,
        Self::BottomRight,
    ];

    fn sides(self) -> (bool, bool, bool, bool) {
        match self {
            Self::Left => (true, false, false, false),
            Self::Right => (false, true, false, false),
            Self::Top => (false, false, true, false),
            Self::Bottom => (false, false, false, true),
            Self::TopLeft => (true, false, true, false),
            Self::TopRight => (false, true, true, false),
            Self::BottomLeft => (true, false, false, true),
            Self::BottomRight => (false, true, false, true),
            Self::Divider => (false, false, false, false),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Gesture {
    Move {
        panel: PanelId,
        grab: Point,
        from: Point,
        pointer: Point,
        keyboard: bool,
    },
    Resize {
        panel: PanelId,
        handle: Handle,
        start: Rect,
        origin: Point,
        pointer: Point,
        keyboard: bool,
    },
}

impl Gesture {
    pub fn panel(&self) -> PanelId {
        match self {
            Self::Move { panel, .. } | Self::Resize { panel, .. } => *panel,
        }
    }

    fn pointer_mut(&mut self) -> &mut Point {
        match self {
            Self::Move { pointer, .. } | Self::Resize { pointer, .. } => pointer,
        }
    }
}

fn target(layout: &Layout, panel: PanelId, grab: Point, pointer: Point, area: Size) -> Target {
    if pointer.x <= DOCK_ZONE {
        return Target::Dock(Edge::Left);
    }
    if pointer.x >= area.width - DOCK_ZONE {
        return Target::Dock(Edge::Right);
    }
    if pointer.y >= area.height - DOCK_ZONE {
        return Target::Dock(Edge::Bottom);
    }
    let floating = layout.panel(panel).floating;
    Target::Float(
        Rect {
            x: pointer.x - grab.x.clamp(0., floating.width - STEP),
            y: pointer.y - grab.y.clamp(0., HEADER),
            ..floating
        }
        .constrain(Rect::of(area)),
    )
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Target {
    Dock(Edge),
    Float(Rect),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    Open,
    Close,
    Toggle,
    Collapse,
    Expand,
    Restore,
    Float,
    Dock(Edge),
    Flip,
    Move,
    Resize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    Panel(PanelId, Op),
    Side(PanelId, Edge),
    Reset,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Workbench {
    pub layout: Layout,
    gesture: Option<Gesture>,
}

impl Workbench {
    pub fn new(layout: Layout) -> Self {
        Self {
            layout,
            gesture: None,
        }
    }

    pub fn gesture(&self) -> Option<&Gesture> {
        self.gesture.as_ref()
    }

    pub fn keyboard(&self) -> bool {
        matches!(
            self.gesture,
            Some(Gesture::Move { keyboard: true, .. } | Gesture::Resize { keyboard: true, .. })
        )
    }

    pub fn begin_move(&mut self, panel: PanelId, pointer: Point, area: Size) {
        self.start_move(panel, pointer, area, false);
    }

    fn start_move(&mut self, panel: PanelId, pointer: Point, area: Size, keyboard: bool) {
        if let Some(frame) = self.layout.frame(panel, area) {
            self.gesture = Some(Gesture::Move {
                panel,
                grab: Point {
                    x: pointer.x - frame.rect.x,
                    y: pointer.y - frame.rect.y,
                },
                from: pointer,
                pointer,
                keyboard,
            });
        }
    }

    pub fn begin_resize(&mut self, panel: PanelId, handle: Handle, pointer: Point, area: Size) {
        self.start_resize(panel, handle, pointer, area, false);
    }

    fn start_resize(
        &mut self,
        panel: PanelId,
        handle: Handle,
        pointer: Point,
        area: Size,
        keyboard: bool,
    ) {
        if let Some(frame) = self.layout.frame(panel, area) {
            self.gesture = Some(Gesture::Resize {
                panel,
                handle,
                start: frame.rect,
                origin: pointer,
                pointer,
                keyboard,
            });
        }
    }

    pub fn drag_to(&mut self, pointer: Point) {
        if let Some(gesture) = &mut self.gesture {
            *gesture.pointer_mut() = pointer;
        }
    }

    fn companion_divider_gesture(&self) -> bool {
        matches!(
            self.gesture,
            Some(Gesture::Resize {
                panel: PanelId::Companion,
                handle: Handle::Divider,
                ..
            })
        ) && matches!(
            self.layout.companion.placement,
            Placement::Docked {
                edge: Edge::Left | Edge::Right
            }
        )
    }

    pub fn nudge_companion_divider(&mut self, columns: i32, area: Size) -> bool {
        let Placement::Docked {
            edge: edge @ (Edge::Left | Edge::Right),
        } = self.layout.companion.placement
        else {
            return false;
        };
        let Some(frame) = self.layout.frame(PanelId::Companion, area) else {
            return false;
        };
        if frame.overlay || frame.collapsed || frame.expanded {
            return false;
        }
        let (min, max) = companion_dock_limits(area.width);
        let delta = columns as f32 * COMPANION_RESIZE_STEP;
        let next = match edge {
            Edge::Left => frame.rect.width + delta,
            Edge::Right => frame.rect.width - delta,
            Edge::Bottom => return false,
        }
        .clamp(min, max);
        let changed = self.layout.companion.dock.get(edge) != next
            || self.layout.companion.dock.left != next
            || self.layout.companion.dock.right != next;
        self.layout.companion.dock.left = next;
        self.layout.companion.dock.right = next;
        changed
    }

    pub fn nudge(&mut self, columns: i32, rows: i32) {
        let step_x = if self.companion_divider_gesture() {
            COMPANION_RESIZE_STEP
        } else {
            STEP
        };
        if let Some(gesture) = &mut self.gesture {
            let pointer = gesture.pointer_mut();
            pointer.x += columns as f32 * step_x;
            pointer.y += rows as f32 * STEP;
        }
    }

    pub fn cancel(&mut self) {
        self.gesture = None;
    }

    pub fn finish(&mut self, area: Size) -> Option<PanelId> {
        let gesture = self.gesture.take()?;
        if let Gesture::Move {
            from,
            pointer,
            keyboard: false,
            ..
        } = gesture
            && from == pointer
        {
            return None;
        }
        self.layout = Self::result(&self.layout, &gesture, area);
        Some(gesture.panel())
    }

    pub fn shown(&self, area: Size) -> Layout {
        match &self.gesture {
            Some(gesture @ Gesture::Resize { .. }) => Self::result(&self.layout, gesture, area),
            _ => self.layout.clone(),
        }
    }

    pub fn preview(&self, area: Size) -> Option<(PanelId, Target, Rect)> {
        let Some(Gesture::Move {
            panel,
            grab,
            pointer,
            ..
        }) = &self.gesture
        else {
            return None;
        };
        let target = target(&self.layout, *panel, *grab, *pointer, area);
        let rect = match target {
            Target::Float(rect) => rect,
            Target::Dock(edge) => {
                let mut docked = self.layout.clone();
                let moved = docked.panel_mut(*panel);
                moved.placement = Placement::Docked { edge };
                moved.collapsed = false;
                moved.restore = None;
                docked.frame(*panel, area)?.rect
            }
        };
        Some((*panel, target, rect))
    }

    fn result(layout: &Layout, gesture: &Gesture, area: Size) -> Layout {
        let mut next = layout.clone();
        match *gesture {
            Gesture::Move {
                panel,
                grab,
                pointer,
                ..
            } => {
                let target = target(layout, panel, grab, pointer, area);
                let moved = next.panel_mut(panel);
                moved.restore = None;
                match target {
                    Target::Dock(edge) => moved.placement = Placement::Docked { edge },
                    Target::Float(rect) => {
                        moved.placement = Placement::Floating;
                        moved.floating = rect;
                    }
                }
            }
            Gesture::Resize {
                panel,
                handle,
                start,
                origin,
                pointer,
                ..
            } => {
                let (dx, dy) = (pointer.x - origin.x, pointer.y - origin.y);
                let bounds = Rect::of(area);
                let resized = next.panel_mut(panel);
                match (handle, resized.placement) {
                    (Handle::Divider, Placement::Docked { edge }) => {
                        let size = match edge {
                            Edge::Left => start.width + dx,
                            Edge::Right => start.width - dx,
                            Edge::Bottom => start.height - dy,
                        };
                        if panel == PanelId::Companion && matches!(edge, Edge::Left | Edge::Right) {
                            let (min, max) = companion_dock_limits(bounds.width);
                            let clamped = size.clamp(min, max);
                            resized.dock.left = clamped;
                            resized.dock.right = clamped;
                        } else {
                            let (extent, room) = dock_extent(edge, bounds);
                            resized
                                .dock
                                .set(edge, size.clamp(MIN_DOCK, (extent - room).max(MIN_DOCK)));
                        }
                    }
                    (Handle::Divider, Placement::Floating) => {}
                    (handle, _) => {
                        let (left, right, top, bottom) = handle.sides();
                        let mut edges = (start.x, start.y, start.right(), start.bottom());
                        if left {
                            edges.0 = (edges.0 + dx).clamp(0., edges.2 - MIN_FLOAT.width);
                        }
                        if right {
                            edges.2 = (edges.2 + dx).clamp(edges.0 + MIN_FLOAT.width, bounds.width);
                        }
                        if top {
                            edges.1 = (edges.1 + dy).clamp(0., edges.3 - MIN_FLOAT.height);
                        }
                        if bottom {
                            edges.3 =
                                (edges.3 + dy).clamp(edges.1 + MIN_FLOAT.height, bounds.height);
                        }
                        resized.placement = Placement::Floating;
                        resized.restore = None;
                        resized.floating = Rect {
                            x: edges.0,
                            y: edges.1,
                            width: edges.2 - edges.0,
                            height: edges.3 - edges.1,
                        };
                    }
                }
            }
        }
        next
    }

    pub fn apply(&mut self, command: Command, area: Size) -> bool {
        let before = self.layout.clone();
        self.gesture = None;
        let (id, op) = match command {
            Command::Reset => {
                let mut layout = Layout::default();
                for id in PanelId::ALL {
                    let kept = self.layout.panel(id);
                    let panel = layout.panel_mut(id);
                    panel.open = kept.open;
                    panel.tab = kept.tab.clone();
                }
                self.layout = layout;
                return self.layout != before;
            }
            Command::Side(id, edge) => {
                let panel = self.layout.panel_mut(id);
                if id == PanelId::Companion {
                    sync_companion_side_width(panel, edge);
                }
                panel.placement = Placement::Docked { edge };
                return self.layout != before;
            }
            Command::Panel(id, op) => (id, op),
        };
        match op {
            Op::Move => {
                if let Some(frame) = self.layout.frame(id, area) {
                    let header = Point {
                        x: frame.rect.x + frame.rect.width / 2.,
                        y: frame.rect.y + HEADER / 2.,
                    };
                    self.start_move(id, header, area, true);
                }
                return false;
            }
            Op::Resize => {
                let handle = match self.layout.panel(id).placement {
                    Placement::Docked { .. } if self.layout.panel(id).restore.is_none() => {
                        Handle::Divider
                    }
                    _ => Handle::BottomRight,
                };
                self.start_resize(id, handle, Point::default(), area, true);
                return false;
            }
            _ => {}
        }
        if op == Op::Expand {
            let panel = self.layout.panel_mut(id);
            panel.open = true;
            panel.collapsed = false;
            if panel.restore.is_none() {
                let original = self.layout.frame(id, area).map(|frame| frame.rect);
                self.layout.panel_mut(id).restore = original;
            }
            return self.layout != before;
        }
        let panel = self.layout.panel_mut(id);
        match op {
            Op::Open => panel.open = true,
            Op::Close => panel.open = false,
            Op::Toggle => panel.open = !panel.open,
            Op::Collapse => {
                panel.open = true;
                panel.restore = None;
                panel.collapsed = !panel.collapsed;
            }
            Op::Expand => unreachable!(),
            Op::Restore => {
                panel.restore = None;
                panel.collapsed = false;
            }
            Op::Float => {
                panel.open = true;
                panel.restore = None;
                panel.placement = Placement::Floating;
            }
            Op::Dock(edge) => {
                if id == PanelId::Companion {
                    sync_companion_side_width(panel, edge);
                }
                panel.open = true;
                panel.restore = None;
                panel.placement = Placement::Docked { edge };
            }
            Op::Flip => {
                let edge = match panel.placement {
                    Placement::Docked { edge: Edge::Left } => Edge::Right,
                    Placement::Docked { edge: Edge::Right } => Edge::Left,
                    _ => Edge::Left,
                };
                if id == PanelId::Companion {
                    sync_companion_side_width(panel, edge);
                }
                panel.restore = None;
                panel.placement = Placement::Docked { edge };
            }
            Op::Move | Op::Resize => {}
        }
        self.layout != before
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Scope {
    pub profile: String,
    pub workbench: String,
}

impl Scope {
    fn key(&self) -> String {
        format!("{}|{}", self.profile, self.workbench)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WindowState {
    pub bounds: Rect,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display: Option<String>,
    #[serde(default)]
    pub maximized: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Display {
    pub id: Option<String>,
    pub usable: Rect,
}

pub fn restore_window(
    saved: Option<&WindowState>,
    displays: &[Display],
    default: Size,
) -> WindowState {
    let primary = displays.first();
    let Some(saved) = saved.filter(|state| {
        state.bounds.finite() && state.bounds.width > 0. && state.bounds.height > 0.
    }) else {
        let usable = primary.map_or(Rect::of(default), |display| display.usable);
        let width = default.width.min(usable.width);
        let height = default.height.min(usable.height);
        return WindowState {
            bounds: Rect {
                x: usable.x + (usable.width - width) / 2.,
                y: usable.y + (usable.height - height) / 2.,
                width,
                height,
            },
            display: primary.and_then(|display| display.id.clone()),
            maximized: false,
        };
    };
    let display = displays
        .iter()
        .find(|display| display.id.is_some() && display.id == saved.display)
        .or(primary);
    let Some(display) = display else {
        return saved.clone();
    };
    WindowState {
        bounds: saved.bounds.constrain(display.usable),
        display: display.id.clone(),
        maximized: saved.maximized,
    }
}

#[derive(Default, Serialize, Deserialize)]
struct File {
    version: u32,
    #[serde(default)]
    workbenches: BTreeMap<String, Layout>,
    #[serde(default)]
    windows: BTreeMap<String, WindowState>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Loaded {
    Fresh,
    Restored,
    Recovered,
}

pub struct Store {
    path: PathBuf,
    file: File,
}

impl Store {
    pub fn open(path: PathBuf) -> (Self, Loaded) {
        let (file, loaded) = match read(&path) {
            Ok(None) => (File::default(), Loaded::Fresh),
            Ok(Some(file)) => (file, Loaded::Restored),
            Err(()) => (File::default(), Loaded::Recovered),
        };
        (Self { path, file }, loaded)
    }

    pub fn layout(&self, scope: &Scope) -> Option<Layout> {
        self.file.workbenches.get(&scope.key()).cloned()
    }

    pub fn window(&self, name: &str) -> Option<WindowState> {
        self.file.windows.get(name).cloned()
    }

    pub fn save_layout(&mut self, scope: &Scope, layout: &Layout) -> Result<(), &'static str> {
        let key = scope.key();
        self.update(|file| {
            file.workbenches.insert(key, layout.clone());
        })
    }

    pub fn save_window(&mut self, name: &str, state: &WindowState) -> Result<(), &'static str> {
        self.update(|file| {
            file.windows.insert(name.to_owned(), state.clone());
        })
    }

    fn update(&mut self, change: impl FnOnce(&mut File)) -> Result<(), &'static str> {
        let mut file = match read(&self.path) {
            Ok(Some(file)) => file,
            _ => std::mem::take(&mut self.file),
        };
        change(&mut file);
        file.version = VERSION;
        self.file = file;
        let mut bytes = serde_json::to_vec_pretty(&self.file).map_err(|_| SAVE_FAILED)?;
        bytes.push(b'\n');
        if bytes.len() as u64 > FILE_MAX_BYTES {
            return Err(SAVE_FAILED);
        }
        crate::preferences::write_atomic(&self.path, &bytes, "workbench").map_err(|()| SAVE_FAILED)
    }
}

fn read(path: &std::path::Path) -> Result<Option<File>, ()> {
    let Some(bytes) = crate::preferences::read_with_limit(path, FILE_MAX_BYTES)? else {
        return Ok(None);
    };
    match serde_json::from_slice::<File>(&bytes) {
        Ok(file) if file.version == VERSION => Ok(Some(file)),
        _ => Err(()),
    }
}
