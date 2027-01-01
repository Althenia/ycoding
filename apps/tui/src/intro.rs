use crate::{
    atelier::{Hotspot, Intent},
    chrome::{self, INFO, LABEL, NOTE, PEAK, RIDGE, SUN, TEXT, WARNING},
    palette::Command,
    projects::Canvas,
    session::{App, Modal},
    style::Color,
};
use std::{
    cell::{Cell, RefCell},
    f64::consts::{PI, TAU},
    sync::Arc,
    time::{Duration, Instant},
};

const PERIOD: u64 = 12_000;
const SIDEBAR_START: u64 = 1_200;
pub(crate) const STEP: u64 = 100;
const FOLD: u64 = 200;

#[derive(Clone, Copy)]
struct Transition {
    from: f64,
    to: f64,
    started: u64,
}
fn ease(x: f64) -> f64 {
    0.5 - 0.5 * (PI * x.clamp(0., 1.)).cos()
}
impl Transition {
    fn value(self, now: u64) -> f64 {
        self.from
            + (self.to - self.from) * ease(now.saturating_sub(self.started) as f64 / FOLD as f64)
    }
    fn remaining(self, now: u64) -> u64 {
        FOLD.saturating_sub(now.saturating_sub(self.started))
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Fold {
    Home,
    Sidebar,
    Index,
}
impl Fold {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Home => "home",
            Self::Sidebar => "sidebar",
            Self::Index => "index",
        }
    }
    fn target(self, app: &App) -> f64 {
        if app.settings.landscape(self.name()) {
            1.
        } else {
            0.
        }
    }
    pub(crate) fn value(self, app: &App) -> f64 {
        if animate(app)
            && let Some(fold) = app.landscape.folds[self as usize]
            && fold.to == self.target(app)
        {
            return fold.value(app.landscape.time(app));
        }
        self.target(app)
    }
}

#[derive(Default)]
struct Playback {
    elapsed: Cell<u64>,
    started: Cell<Option<u64>>,
}
impl Playback {
    fn elapsed(&self, now: u64) -> u64 {
        self.elapsed.get().saturating_add(
            self.started
                .get()
                .map_or(0, |start| now.saturating_sub(start)),
        )
    }
    fn play(&self, now: u64, running: bool) {
        if running {
            self.started.set(self.started.get().or(Some(now)));
        } else {
            self.elapsed.set(self.elapsed(now));
            self.started.set(None);
        }
    }
}

#[derive(Default)]
pub(crate) struct Motion {
    clock: Option<Instant>,
    sample: Cell<Option<u64>>,
    sky: Playback,
    team: [Playback; 2],
    overlay: Cell<bool>,
    folds: [Option<Transition>; 3],
    field: RefCell<Option<Scene>>,
    portrait: RefCell<Option<Scene>>,
    shown: Cell<Option<Area>>,
}
pub(crate) fn animate(app: &App) -> bool {
    app.settings.animations()
        && app.settings.landscape("motion")
        && app.online
        && !app.terminal_hidden()
        && !app.transcript.still
        && crate::ink::depth() != crate::ink::Depth::None
}
pub(crate) fn exposed(app: &App) -> bool {
    matches!(app.modal, Modal::None)
        && !app.finder_open()
        && !app.inspecting()
        && app.message_menu.is_none()
        && app.more_tools.is_none()
        && app.dot_thread.is_none()
        && app.frontend_route().is_none()
        && app.rail.sessions.is_none()
        && app.rail.menu.is_none()
        && app.text_selection.is_none()
        && app.slash.is_none()
        && app.completion.is_none()
        && app
            .actions
            .toast
            .as_ref()
            .is_none_or(|notice| notice.until <= Instant::now())
        && app.quit_hint(Instant::now()).is_none()
        && !crate::view::modal_overlay_open(app)
        && !crate::find::engaged(app)
        && crate::composer::visible(app).is_none()
}
impl Motion {
    pub(crate) fn start(&mut self) {
        self.clock = Some(Instant::now());
    }
    pub(crate) fn time(&self, app: &App) -> u64 {
        self.sample
            .get()
            .unwrap_or_else(|| app.presentation_time.unwrap_or_default())
    }
    pub(crate) fn sample(&self) {
        if let Some(clock) = self.clock {
            self.sample.set(Some(clock.elapsed().as_millis() as u64));
        }
    }
    pub(crate) fn team_overlay(&self) {
        self.overlay.set(true);
    }
    pub(crate) fn team_elapsed(&self, app: &App) -> u64 {
        let elapsed = self.team[usize::from(self.overlay.get())].elapsed(self.time(app));
        elapsed - elapsed % STEP
    }
    pub(crate) fn team_tick(&self, app: &App, visible_running: bool) -> Option<u64> {
        let active = visible_running && crate::team_motion::enabled(app);
        let overlay = self.overlay.get();
        let playback = &self.team[usize::from(overlay)];
        let now = self.time(app);
        self.team[usize::from(!overlay)].play(now, false);
        playback.play(now, active);
        active.then(|| STEP - playback.elapsed(now) % STEP)
    }
    pub(crate) fn pause(&self, app: &App) {
        self.sample();
        let now = self.time(app);
        self.sky.play(now, false);
        for layer in &self.team {
            layer.play(now, false);
        }
    }
    pub(crate) fn begin(&self, app: &App) {
        self.sample();
        self.shown.set(None);
        self.overlay.set(false);
        if !animate(app) || !exposed(app) {
            self.sky.play(self.time(app), false);
        }
    }
}
impl App {
    pub(crate) fn landscape_home(&self) -> bool {
        self.id.is_none() && !self.has_local_submissions() && self.visible_destination().is_none()
    }
    pub(crate) fn change_landscape(&mut self, command: Command) -> bool {
        let before = [Fold::Home, Fold::Sidebar, Fold::Index].map(|fold| fold.value(self));
        let from_home = self.landscape_home();
        let expanded = self.settings.landscape("index");
        let edits: &[(&str, bool)] = match command {
            Command::WorkspaceIndex => &[("index", from_home || !expanded)],
            Command::Landscape if !from_home && !expanded => &[("index", true), ("sidebar", true)],
            Command::Landscape if from_home => &[("home", !self.settings.landscape("home"))],
            Command::Landscape => &[("sidebar", !self.settings.landscape("sidebar"))],
            Command::LandscapeMotion => &[("motion", !self.settings.landscape("motion"))],
            _ => return false,
        };
        if let Err(error) = self.settings.update_landscape(edits) {
            self.status(format!("Could not save landscape: {error}"), true);
            return false;
        }
        let now = self.landscape.time(self);
        let moving = animate(self);
        if command == Command::LandscapeMotion {
            if !moving {
                self.landscape.pause(self);
            }
            self.landscape.folds = [None; 3];
        }
        for fold in [Fold::Home, Fold::Sidebar, Fold::Index] {
            let index = fold as usize;
            let to = fold.target(self);
            let from = before[index];
            if edits.iter().any(|(name, _)| *name == fold.name()) {
                self.landscape.folds[index] = (moving
                    && from != to
                    && (!from_home || fold == Fold::Home))
                    .then_some(Transition {
                        from,
                        to,
                        started: now,
                    });
            }
        }
        true
    }
    pub(crate) fn fold_deadline(&self, size: (usize, usize), now: Instant) -> Option<Instant> {
        if !animate(self) || !exposed(self) {
            return None;
        }
        let time = self.landscape.time(self);
        let home = self.landscape_home();
        if !home && crate::atelier::index_width(size) == 0 {
            return None;
        }
        self.landscape
            .folds
            .iter()
            .enumerate()
            .filter(|(i, _)| (*i == 0) == home)
            .filter_map(|(_, fold)| fold.map(|fold| fold.remaining(time)))
            .filter(|&ms| ms > 0)
            .min()
            .map(|ms| now + Duration::from_millis(ms.min(25)))
    }
    pub(crate) fn landscape_visible(&self, size: (usize, usize)) -> bool {
        animate(self)
            && self.settings.braille_wires()
            && exposed(self)
            && self.landscape.shown.get().is_some_and(|area| {
                area.screen == size
                    && if area.small {
                        self.settings.landscape("sidebar") && self.settings.landscape("index")
                    } else {
                        self.settings.landscape("home")
                    }
            })
    }
    pub(crate) fn sync_landscape(&self, size: (usize, usize)) -> Option<Animation> {
        let enabled = self.landscape_visible(size);
        let time = self.landscape.time(self);
        self.landscape.sky.play(time, enabled);
        if !enabled {
            if self.landscape.shown.get().is_none() {
                self.landscape.field.borrow_mut().take();
            }
            return None;
        }
        let area = self.landscape.shown.get()?;
        let field = self.landscape.field.borrow().as_ref()?.field.clone();
        let now = Instant::now();
        let phase = self.landscape.sky.elapsed(time) % PERIOD;
        Some(Animation {
            area,
            field,
            phase,
            origin: now,
            next: now + Duration::from_millis(STEP - phase % STEP),
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Area {
    x: usize,
    y: usize,
    width: usize,
    rows: usize,
    small: bool,
    screen: (usize, usize),
}
#[derive(Debug, PartialEq)]
pub(crate) struct Patch {
    area: Area,
    dots: Vec<(char, Color)>,
}
impl Patch {
    pub(crate) fn dot(&self, col: usize, row: usize) -> (char, Color) {
        self.dots[row * self.area.width + col]
    }
    pub(crate) fn screen(&self) -> (usize, usize) {
        self.area.screen
    }
    pub(crate) fn cells(&self) -> impl Iterator<Item = (usize, usize, char, Color)> + '_ {
        let area = self.area;
        self.dots
            .iter()
            .enumerate()
            .filter_map(move |(at, &(glyph, ink))| {
                let x = at % area.width;
                let y = at / area.width;
                (y != 0 || x + 7 < area.width).then_some((area.x + x, area.y + y, glyph, ink))
            })
    }
}
pub(crate) struct Animation {
    area: Area,
    field: Arc<Field>,
    phase: u64,
    origin: Instant,
    pub next: Instant,
}
impl Animation {
    pub(crate) fn tick(&mut self, now: Instant) -> Patch {
        let elapsed = now.saturating_duration_since(self.origin).as_millis() as u64;
        let time = (self.phase + elapsed) % PERIOD;
        self.next = now + Duration::from_millis(STEP - time % STEP);
        self.field.paint(self.area, time - time % STEP, true)
    }
}

struct Field {
    width: usize,
    height: usize,
    small: bool,
    aspect: f64,
    theme: String,
    light: bool,
    seeds: Vec<f64>,
    colors: [Color; 18],
    resolved: [Color; 18],
}

struct Scene {
    field: Arc<Field>,
    tick: u64,
    patch: Arc<Patch>,
}

fn noise(x: usize, y: usize) -> f64 {
    let a = (23591 + x as u32).wrapping_mul(374761393);
    let b = (917 + y as u32).wrapping_mul(668265263);
    let n = a.wrapping_add(b);
    let n = (n ^ (n >> 13)).wrapping_mul(1274126177);
    f64::from(n ^ (n >> 16)) / 4294967296.
}

fn ridge(points: &[(f64, f64)], u: f64) -> f64 {
    let i = points
        .partition_point(|&(x, _)| x < u)
        .clamp(1, points.len() - 1);
    let (x, y) = points[i - 1];
    let (end, to) = points[i];
    let t = ((u - x) / (end - x)).clamp(0., 1.);
    y + (to - y) * (t * 0.64 + ease(t) * 0.36)
}

const FAR: &[(f64, f64)] = &[
    (-0.2, 0.52),
    (0.02, 0.52),
    (0.074, 0.57),
    (0.118, 0.516),
    (0.181, 0.555),
    (0.222, 0.5),
    (0.286, 0.586),
    (0.34, 0.545),
    (0.391, 0.49),
    (0.438, 0.514),
    (0.50, 0.457),
    (0.548, 0.392),
    (0.577, 0.418),
    (0.61, 0.468),
    (0.674, 0.5),
    (0.73, 0.434),
    (0.79, 0.468),
    (0.848, 0.54),
    (0.9, 0.496),
    (0.966, 0.545),
    (1.1, 0.47),
];
const MID: &[(f64, f64)] = &[
    (-0.2, 0.81),
    (-0.03, 0.565),
    (0.076, 0.61),
    (0.12, 0.66),
    (0.206, 0.597),
    (0.283, 0.67),
    (0.327, 0.649),
    (0.411, 0.558),
    (0.454, 0.582),
    (0.50, 0.54),
    (0.595, 0.622),
    (0.647, 0.6),
    (0.724, 0.522),
    (0.776, 0.548),
    (0.81, 0.592),
    (0.894, 0.56),
    (0.96, 0.628),
    (1.2, 0.55),
];
const NEAR: &[(f64, f64)] = &[
    (-0.3, 0.88),
    (0., 0.69),
    (0.073, 0.74),
    (0.149, 0.697),
    (0.223, 0.743),
    (0.294, 0.818),
    (0.38, 0.743),
    (0.445, 0.674),
    (0.497, 0.696),
    (0.554, 0.74),
    (0.606, 0.755),
    (0.722, 0.69),
    (0.767, 0.645),
    (0.82, 0.693),
    (0.89, 0.705),
    (0.924, 0.751),
    (1.15, 0.668),
];

const PALETTE: [u32; 18] = [
    0xf8f4ed, 0xadccf0, 0xffc568, 0xff9d8a, 0x8d82bb, 0xc4b0f2, 0x605989, 0x494774, 0xe4d5ff,
    0xa498db, 0x8d87c4, 0x8278b6, 0x9a8bc8, 0xffe4aa, 0xe4dfd7, 0xa8b8d7, 0xc8bcf7, 0xbebfea,
];

#[derive(Clone, Copy)]
struct Dot {
    ink: usize,
    alpha: f64,
}
impl Dot {
    fn new(ink: usize, alpha: f64) -> Self {
        Self {
            ink,
            alpha: alpha.clamp(0., 1.),
        }
    }
}

impl Field {
    fn render(
        app: &App,
        area: Area,
        height: usize,
        elapsed: u64,
        slot: &RefCell<Option<Scene>>,
    ) -> Arc<Patch> {
        let tick = (elapsed - elapsed % STEP) % PERIOD;
        let width = area.width;
        let small = area.small;
        let (x, y) = app.pictures.cell_px;
        let aspect = if x == 0 || y == 0 {
            1.
        } else {
            (2. * f64::from(x) / f64::from(y)).clamp(0.5, 2.)
        };
        let mut slot = slot.borrow_mut();
        let theme = crate::history::theme(app);
        let light = crate::ink::light(app);
        if let Some(scene) = slot.as_mut().filter(|scene| {
            let f = &scene.field;
            (
                f.width,
                f.height,
                f.small,
                f.aspect,
                f.theme.as_str(),
                f.light,
            ) == (width, height, small, aspect, theme, light)
        }) {
            if scene.tick != tick || scene.patch.area != area {
                scene.patch = Arc::new(scene.field.paint(area, tick, false));
                scene.tick = tick;
            }
            return scene.patch.clone();
        }
        let colors = if theme == crate::theme::DEFAULT && !light {
            PALETTE.map(|hex| Color::Rgb {
                r: (hex >> 16) as u8,
                g: (hex >> 8) as u8,
                b: hex as u8,
            })
        } else {
            [
                TEXT, INFO, WARNING, SUN, RIDGE, NOTE, PEAK, PEAK, NOTE, RIDGE, RIDGE, RIDGE, NOTE,
                WARNING, TEXT, LABEL, NOTE, INFO,
            ]
        };
        let field = Arc::new(Self {
            width,
            height,
            small,
            aspect,
            theme: theme.into(),
            light,
            seeds: (0..width * 2 * height * 4)
                .map(|index| noise(index % (width * 2), index / (width * 2)))
                .collect(),
            colors,
            resolved: colors.map(|ink| crate::theme::resolve(app, ink)),
        });
        let patch = Arc::new(field.paint(area, tick, false));
        *slot = Some(Scene {
            field,
            tick,
            patch: patch.clone(),
        });
        patch
    }
    fn paint(&self, area: Area, time: u64, resolved: bool) -> Patch {
        let (n, m) = (self.width * 2, self.height * 4);
        let start = if self.small { SIDEBAR_START } else { 0 };
        let t = ((time % PERIOD + start) % PERIOD) as f64 / PERIOD as f64;
        let angle = t * TAU;
        let sky_height = m as f64;
        let columns = n as f64;
        let sun = (
            0.643 * columns + sky_height * 0.025 * angle.sin(),
            (0.369 + 0.043 * angle.cos()) * sky_height,
        );
        let radius = if self.small { 0.225 } else { 0.209 } * sky_height;
        let mut pixels = vec![None; n * m];
        for i in 0..n {
            let u = i as f64 / columns;
            let a = u + 0.018 * (angle - 0.5).sin();
            let b = u + 0.033 * (angle - 1.05).sin();
            let c = u + 0.05 * (angle - 1.4).sin();
            let far = ridge(FAR, a) + 0.012 * (96. * a).sin() + 0.007 * (190. * a).cos();
            let mid = ridge(MID, b) + 0.014 * (74. * b).sin() + 0.009 * (168. * b).sin();
            let front = ridge(NEAR, c) + 0.018 * (49. * c).sin() + 0.008 * (133. * c).cos();
            let floor = 0.864
                + 0.052 * (11. * u + 1.3 + 0.3 * angle.cos()).sin()
                + 0.03 * (27. * u + 1.4).sin();
            let dx = (i as f64 - sun.0) * self.aspect;
            for j in 0..m {
                let index = j * n + i;
                let y = j as f64;
                let v = y / sky_height;
                let r = self.seeds[index];
                let dy = y - sun.1;
                let mut alpha = 1.;
                let ink = if v > front {
                    let q = (v - front) / (floor - front);
                    alpha = (1.08 - q * 0.5).clamp(0.26, 1.);
                    if v < front + 1. / sky_height {
                        10
                    } else if v < floor + 0.02 && r < 0.72 - q.clamp(0., 1.) * 0.55 {
                        if r < 0.1 { 6 } else { 7 }
                    } else if v < floor + 0.048 && r < 0.1 {
                        7
                    } else {
                        continue;
                    }
                } else if v >= mid {
                    let q = v - mid;
                    if q <= 0.9 / sky_height {
                        5
                    } else if r > q * 2.75 + 0.03 {
                        if r > 0.54 + q { 9 } else { 11 }
                    } else if r < 0.2 {
                        6
                    } else {
                        continue;
                    }
                } else if v >= far {
                    let q = v - far;
                    if q < 1. / sky_height {
                        if u > 0.48 && u < 0.74 { 8 } else { 1 }
                    } else if r > q * 1.6 - 0.05 {
                        if r < 0.42 || q > 0.095 { 12 } else { 5 }
                    } else {
                        4
                    }
                } else if dx * dx + dy * dy <= radius * radius {
                    let q = dy / radius;
                    if q >= 0.035 && j.is_multiple_of(3) {
                        continue;
                    }
                    if q < -0.26 {
                        0
                    } else if q < 0.05 {
                        13
                    } else if q < 0.36 {
                        2
                    } else {
                        3
                    }
                } else if v > 0.331 && v < 0.594 && (j.is_multiple_of(4) || j.is_multiple_of(6)) {
                    let glow = (56. * u + y * 8. - angle * 2.).cos() + (29. * u + angle - y).sin();
                    if glow <= 0.29 || r >= 0.75 {
                        continue;
                    }
                    alpha = 0.55 + 0.25 * glow;
                    if v < 0.42 { 6 } else { 4 }
                } else if v < 0.39 && r > if self.small { 0.988 } else { 0.994 } {
                    alpha = 0.53 + 0.37 * (2. * angle + 78. * r + i as f64).sin();
                    if r > 0.9987 { 14 } else { 15 }
                } else {
                    continue;
                };
                pixels[index] = Some(Dot::new(ink, alpha));
            }
        }
        let mut put = |x: isize, y: isize, ink, alpha| {
            if (0..n as isize).contains(&x) && (0..m as isize).contains(&y) {
                pixels[y as usize * n + x as usize] = Some(Dot::new(ink, alpha));
            }
        };
        for (u, v, ink, p) in [
            (0.142, 0.175, 2, 0.),
            (0.837, 0.245, 1, 2.1),
            (0.379, 0.116, 16, 4.8),
        ] {
            let (x, y) = ((u * columns) as isize, (v * sky_height) as isize);
            let a = 0.5 + 0.5 * (2. * angle + p).cos();
            put(x, y, ink, 1.);
            for (dx, dy) in [(0, 1), (1, 0), (-1, 0), (0, -1)] {
                put(x + dx, y + dy, ink, 0.16 + 0.83 * a);
            }
            if !self.small {
                for dy in [-2, 2] {
                    put(x, y + dy, ink, 0.52 * a);
                }
            }
        }
        for (start, x, len, duration) in [
            (0.018, 0.48, 0.158, 0.12),
            (0.53, 0.91, 0.163, 0.117),
            (0.81, 0.35, 0.115, 0.1),
        ] {
            let q = (t - start) / duration;
            if q <= 0. || q >= 1. {
                continue;
            }
            let count = if self.small { 6 } else { 14 };
            for k in 0..count {
                let x = ((x - len * q) * columns + k as f64).floor() as isize;
                let y = ((0.04 + 0.26 * q) * sky_height
                    - k as f64 / if self.small { 1.45 } else { 1.65 })
                .floor() as isize;
                put(
                    x,
                    y,
                    if k == 0 { 0 } else { 17 },
                    (q * PI).sin() * (1. - k as f64 / count as f64),
                );
            }
        }
        let colors = if resolved {
            &self.resolved
        } else {
            &self.colors
        };
        let mut dots = Vec::with_capacity(area.rows * area.width);
        for row in 0..area.rows {
            for col in 0..area.width {
                let mut bits = 0;
                let mut weights = [0u8; 18];
                let mut dominant = 0;
                for (k, bit) in [1u32, 2, 4, 64, 8, 16, 32, 128].into_iter().enumerate() {
                    let ix = (row * 4 + k % 4) * n + col * 2 + k / 4;
                    if let Some(dot) = pixels[ix]
                        && dot.alpha > self.seeds[(ix + 97) % pixels.len()]
                    {
                        bits |= bit;
                        weights[dot.ink] += 1;
                        if weights[dot.ink] > weights[dominant] {
                            dominant = dot.ink;
                        }
                    }
                }
                let symbol = if bits == 0 {
                    ' '
                } else {
                    char::from_u32(0x2800 + bits).unwrap_or(' ')
                };
                dots.push((
                    symbol,
                    if bits == 0 {
                        if resolved { self.resolved[0] } else { TEXT }
                    } else {
                        colors[dominant]
                    },
                ));
            }
        }
        Patch { area, dots }
    }
}

pub(crate) fn portrait_sky(app: &App, width: usize, rows: usize, time: u64) -> Arc<Patch> {
    let area = Area {
        x: 0,
        y: 0,
        width,
        rows,
        small: true,
        screen: (width, rows),
    };
    Field::render(app, area, rows, time, &app.landscape.portrait)
}

pub(crate) struct Landscape {
    pub left: usize,
    pub top: usize,
    pub width: usize,
    pub height: usize,
    pub rows: usize,
    pub small: bool,
}
impl Landscape {
    pub(crate) fn draw(
        &self,
        app: &App,
        paper: &mut Canvas,
        hits: &mut Vec<Hotspot>,
        screen: (usize, usize),
        origin: (usize, usize),
    ) {
        let Self {
            left,
            top,
            width,
            height,
            rows,
            small,
        } = *self;
        if width < 18 || height == 0 {
            return;
        }
        if rows == 0 {
            let label = "Show landscape ▾";
            let start = left + (width - 16) / 2;
            let end = paper.text(start, top, left + width, label, chrome::SUBDUED, false);
            if end > start {
                hits.push(Hotspot {
                    row: top,
                    cols: start..end,
                    intent: Intent::Run(Command::Landscape),
                });
            }
            return;
        }
        let area = Area {
            x: left + origin.0,
            y: top + origin.1,
            width,
            rows,
            small,
            screen,
        };
        app.landscape.shown.set(Some(area));
        let now = app.landscape.time(app);
        app.landscape.sky.play(now, app.landscape_visible(screen));
        let patch = Field::render(
            app,
            area,
            height,
            app.landscape.sky.elapsed(now),
            &app.landscape.field,
        );
        for (index, &(symbol, ink)) in patch.dots.iter().enumerate() {
            let x = index % width;
            let y = index / width;
            if symbol != ' ' && (y > 0 || x + 7 < width) {
                paper.text(
                    left + x,
                    top + y,
                    left + width,
                    symbol.encode_utf8(&mut [0; 4]),
                    ink,
                    false,
                );
            }
        }
        let end = left + width;
        if app.settings.animations()
            && !app.transcript.still
            && crate::ink::depth() != crate::ink::Depth::None
        {
            let playing = app.settings.landscape("motion");
            paper.text(
                end - 6,
                top,
                end - 3,
                if playing { "Ⅱ" } else { "▶" },
                LABEL,
                true,
            );
            hits.push(Hotspot {
                row: top,
                cols: end - 7..end - 4,
                intent: Intent::Run(Command::LandscapeMotion),
            });
        }
        paper.text(end - 3, top, end, "⌃", LABEL, true);
        hits.push(Hotspot {
            row: top,
            cols: end - 4..end - 1,
            intent: Intent::Run(Command::Landscape),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing;

    fn sidebar() -> (testing::Grid, Animation) {
        let mut app = crate::browse::sample();
        app.transcript.still = false;
        app.system_light = false;
        app.presentation_time = Some(0);
        let mut paper = Canvas::filled((26, 7), chrome::CHROME);
        Landscape {
            left: 0,
            top: 0,
            width: 26,
            height: 7,
            rows: 7,
            small: true,
        }
        .draw(&app, &mut paper, &mut Vec::new(), (130, 40), (0, 3));
        let grid = testing::grid(&paper.frame(None));
        (grid, app.sync_landscape((130, 40)).unwrap())
    }

    #[test]
    fn team_sidebar_matches_the_preview_initial_sky_and_live_patch() {
        let (grid, mut animation) = sidebar();
        for (x, y, glyph, r, g, b) in [
            (3, 1, "⠉", 255, 197, 104),
            (9, 0, "⣠", 200, 188, 247),
            (12, 0, "⠄", 190, 191, 234),
            (21, 1, "⠡", 168, 184, 215),
            (17, 2, "⣿", 248, 244, 237),
            (12, 3, "⣠", 173, 204, 240),
            (8, 4, "⣿", 196, 176, 242),
            (12, 5, "⡪", 73, 71, 116),
        ] {
            let cell = &grid.row(y)[x];
            assert_eq!(cell.symbol(), glyph, "initial sky at {x},{y}");
            assert_eq!(cell.fg, iocraft::Color::Rgb { r, g, b }, "ink at {x},{y}");
        }
        let next = animation.tick(animation.origin + Duration::from_millis(100));
        assert!(next.cells().any(|(x, y, glyph, ink)| {
            (x, y, glyph, ink)
                == (
                    8,
                    7,
                    '⣿',
                    Color::Rgb {
                        r: 141,
                        g: 130,
                        b: 187,
                    },
                )
        }));
    }

    #[test]
    fn team_sidebar_loop_protects_the_controls_and_matches_the_first_frame() {
        let (grid, mut animation) = sidebar();
        assert_eq!(grid.row(0)[20].symbol(), "Ⅱ");
        assert_eq!(grid.row(0)[23].symbol(), "⌃");
        let first = animation.tick(animation.origin);
        assert_eq!(first.cells().count(), 26 * 7 - 7);
        for (x, y, glyph, ink) in first.cells() {
            assert!(y > 3 || x < 19);
            let cell = &grid.row(y - 3)[x];
            assert_eq!(cell.symbol(), glyph.to_string(), "patch at {x},{y}");
            if glyph != ' ' {
                assert_eq!(cell.fg, testing::rgb(ink), "patch ink at {x},{y}");
            }
        }
        for ms in [99, 100, 3000, 6000, 9000, 12000] {
            let patch = animation.tick(animation.origin + Duration::from_millis(ms));
            assert_eq!(patch == first, matches!(ms, 99 | 12000), "at {ms} ms");
        }
    }
}
