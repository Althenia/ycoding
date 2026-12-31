use super::{Scene, ansi, images::Images, screen::Screen};
use crate::terminal::{Frame, Key, safe};
use futures_util::{
    FutureExt as _, StreamExt as _, future::Either, select_biased, stream::BoxStream,
};
use iocraft::{Canvas, ElementExt as _, TerminalBackend, TerminalEvent, element};
use std::{
    io::{self, Write as _},
    sync::{Arc, Mutex, MutexGuard},
    time::{Duration, Instant},
};

const SYNC_BEGIN: &[u8] = b"\x1b[?2026h";
const SYNC_END: &[u8] = b"\x1b[?2026l";
const ENTER: &[u8] = b"\x1b[?1049h\x1b[?7l\x1b[?25l\x1b[2J";
const LEAVE: &[u8] = b"\x1b[0m\x1b[?7h\x1b[?25h\x1b[?1049l";
const MODES_ON: &[u8] = b"\x1b[?2004h\x1b[?1004h\x1b[?2031h\x1b[?996n\x1b[>7u\x1b[?u\x1b[>4;1m";
const MODES_OFF: &[u8] = b"\x1b[>4;0m\x1b[<u\x1b[?2031l\x1b[?1004l\x1b[?2004l";
const PASTE_EVENTS_ON: &[u8] = b"\x1b[?5522h";
const PASTE_EVENTS_OFF: &[u8] = b"\x1b[?5522l";
const MOUSE_ON: &[u8] = b"\x1b[?1000h\x1b[?1002h\x1b[?1003h\x1b[?1006h";
const MOUSE_OFF: &[u8] = b"\x1b[?1006l\x1b[?1003l\x1b[?1002l\x1b[?1000l";
const GRAPHICS_PROBE: &[u8] = b"\x1b_Gi=16777215,a=q,s=1,v=1,t=d,f=24;AAAA\x1b\\";
const ANIMATION_PROBE: &[u8] = b"\x1b_Gi=16777214,a=q,e=f\x1b\\";
const TERMINAL_PROBE: &[u8] = b"\x1b[16t\x1b[c";

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct Geometry {
    pub cols: u16,
    pub rows: u16,
    pub cell_width: u16,
    pub cell_height: u16,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) enum Capability {
    #[default]
    Unknown,
    Kitty,
    None,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Multiplexer {
    None,
    Tmux,
    Screen,
}

pub(crate) struct Core {
    out: Box<dyn io::Write + Send>,
    frame: Vec<u8>,
    shown: Option<Canvas>,
    presented: std::sync::Weak<Scene>,
    repaint: bool,
    cursor: Option<(u16, u16)>,
    placed: Option<Option<(u16, u16)>>,
    title: Option<String>,
    mouse: bool,
    depth: crate::ink::Depth,
    multiplexer: Multiplexer,
    active: bool,
    raw: Option<Raw>,
    geometry: Geometry,
    support: Capability,
    kitty_animation_supported: bool,
    text_fallback: bool,
    probe_pending: bool,
    graphics: Vec<u8>,
    images: Option<Arc<Images>>,
    paste_events: bool,
}

impl Core {
    fn new(out: Box<dyn io::Write + Send>) -> Self {
        let multiplexer = if std::env::var_os("TMUX").is_some() {
            Multiplexer::Tmux
        } else if std::env::var_os("STY").is_some() {
            Multiplexer::Screen
        } else {
            Multiplexer::None
        };
        Self {
            out,
            frame: Vec::new(),
            shown: None,
            presented: std::sync::Weak::new(),
            repaint: true,
            cursor: None,
            placed: None,
            title: None,
            mouse: true,
            depth: crate::ink::depth(),
            multiplexer,
            active: false,
            raw: None,
            geometry: Geometry::default(),
            support: Capability::Unknown,
            kitty_animation_supported: kitty_animation(),
            text_fallback: false,
            probe_pending: false,
            graphics: Vec::new(),
            images: None,
            paste_events: ["SSH_CONNECTION", "SSH_CLIENT", "SSH_TTY"]
                .iter()
                .all(|name| std::env::var_os(name).is_none()),
        }
    }

    fn pass(&self) -> crate::graphics::kitty::Passthrough {
        match self.multiplexer {
            Multiplexer::Tmux => crate::graphics::kitty::Passthrough::Tmux,
            Multiplexer::None | Multiplexer::Screen => crate::graphics::kitty::Passthrough::None,
        }
    }

    fn set_geometry(&mut self, geometry: Geometry) {
        self.geometry = geometry;
        if let Some(images) = &self.images {
            images.set_cell((geometry.cell_width, geometry.cell_height));
        }
    }

    fn set_graphics(&mut self, capability: Capability) {
        self.support = capability;
        if let Some(images) = &self.images {
            images.set_capability(match capability {
                Capability::Kitty => crate::graphics::store::Capability::Kitty {
                    animation: self.kitty_animation_supported,
                },
                Capability::None => crate::graphics::store::Capability::None,
                Capability::Unknown => crate::graphics::store::Capability::Unknown,
            });
        }
    }

    fn set_text_fallback(&mut self, enabled: bool) -> io::Result<()> {
        if self.text_fallback == enabled {
            return Ok(());
        }
        self.text_fallback = enabled;
        if let Some(images) = self.images.clone() {
            images.set_text_fallback(enabled);
            if enabled && self.active {
                let mut bytes = Vec::new();
                if images.clear(&mut bytes) {
                    self.emit(&bytes)?;
                }
            }
        }
        self.repaint = true;
        Ok(())
    }

    fn append_probes(&mut self, bytes: &mut Vec<u8>) {
        if self.multiplexer == Multiplexer::Screen {
            self.set_graphics(Capability::None);
            self.probe_pending = false;
            bytes.extend_from_slice(TERMINAL_PROBE);
            return;
        }
        let mut probe = Vec::new();
        self.passthrough(GRAPHICS_PROBE, &mut probe);
        self.passthrough(ANIMATION_PROBE, &mut probe);
        bytes.append(&mut probe);
        bytes.extend_from_slice(TERMINAL_PROBE);
        self.probe_pending = true;
    }

    fn passthrough(&self, sequence: &[u8], out: &mut Vec<u8>) {
        match self.multiplexer {
            Multiplexer::None => out.extend_from_slice(sequence),
            Multiplexer::Tmux => {
                out.extend_from_slice(b"\x1bPtmux;");
                for &byte in sequence {
                    if byte == 0x1b {
                        out.push(0x1b);
                    }
                    out.push(byte);
                }
                out.extend_from_slice(b"\x1b\\");
            }
            Multiplexer::Screen => {
                out.extend_from_slice(b"\x1bP");
                out.extend_from_slice(sequence);
                out.extend_from_slice(b"\x1b\\");
            }
        }
    }

    fn emit(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.out.write_all(bytes)?;
        self.out.flush()
    }

    fn acquire(&mut self) -> io::Result<()> {
        if self.active {
            return Ok(());
        }
        self.raw = Some(Raw::enable()?);
        let mut bytes = Vec::new();
        bytes.extend_from_slice(ENTER);
        bytes.extend_from_slice(MODES_ON);
        if self.paste_events {
            bytes.extend_from_slice(PASTE_EVENTS_ON);
        }
        if self.mouse {
            bytes.extend_from_slice(MOUSE_ON);
        }
        self.append_probes(&mut bytes);
        if let Some(images) = &self.images {
            images.reset();
        }
        self.active = true;
        self.repaint = true;
        self.placed = None;
        let written = self.emit(&bytes);
        if written.is_err() {
            self.release();
        }
        written
    }

    fn release(&mut self) {
        if !self.active {
            return;
        }
        let mut bytes = Vec::new();
        if let Some(images) = self.images.clone() {
            images.clear(&mut bytes);
        }
        let graphics = std::mem::take(&mut self.graphics);
        if !graphics.is_empty() {
            self.passthrough(&graphics, &mut bytes);
        }
        if self.mouse {
            bytes.extend_from_slice(MOUSE_OFF);
        }
        if self.paste_events {
            bytes.extend_from_slice(PASTE_EVENTS_OFF);
        }
        bytes.extend_from_slice(MODES_OFF);
        bytes.extend_from_slice(LEAVE);
        let _ = self.emit(&bytes);
        self.raw = None;
        self.active = false;
        self.shown = None;
        self.repaint = true;
        self.placed = None;
    }

    fn reply(&mut self, reply: crate::terminal::Reply) {
        use crate::terminal::Reply;
        match reply {
            Reply::Graphics {
                id: 16_777_215, ok, ..
            } => {
                self.set_graphics(if ok {
                    Capability::Kitty
                } else {
                    Capability::None
                });
            }
            Reply::Graphics {
                id: 16_777_214,
                ok,
                feature,
                placeholders,
            } => {
                if ok && (feature.is_none() || feature == Some(b'f')) {
                    self.kitty_animation_supported = true;
                    if self.support == Capability::Kitty {
                        self.set_graphics(Capability::Kitty);
                    }
                } else if !ok && (feature.is_none() || feature == Some(b'f')) {
                    self.kitty_animation_supported = false;
                    if self.support == Capability::Kitty {
                        self.set_graphics(Capability::Kitty);
                    }
                } else if ok && placeholders {
                    self.set_graphics(Capability::Kitty);
                }
            }
            Reply::CellSize { width, height } if width > 0 && height > 0 => {
                self.set_geometry(Geometry {
                    cell_width: width,
                    cell_height: height,
                    ..self.geometry
                });
            }
            Reply::DeviceAttributes if self.probe_pending => {
                self.probe_pending = false;
                if self.support == Capability::Unknown {
                    self.set_graphics(Capability::None);
                }
            }
            _ => {}
        }
    }

    fn begin(&mut self) {
        self.frame.clear();
    }

    fn write_canvas(&mut self, canvas: &Canvas) {
        let previous = if self.repaint {
            None
        } else {
            self.shown.as_ref()
        };
        ansi::diff(previous, canvas, self.depth, &mut self.frame);
        self.shown = Some(canvas.clone());
        self.repaint = false;
        self.placed = None;
    }

    fn finish(&mut self) -> io::Result<()> {
        if !self.active
            || self.presented.upgrade().is_some_and(|scene| {
                scene.frame.width != usize::from(self.geometry.cols)
                    || scene.frame.lines.len() != usize::from(self.geometry.rows)
            })
        {
            self.frame.clear();
            self.repaint = true;
            return Ok(());
        }
        if self.repaint
            && let Some(canvas) = self.shown.take()
        {
            self.write_canvas(&canvas);
        }
        let mut images = Vec::new();
        if let Some(store) = &self.images {
            store.flush(&mut images);
        }
        let graphics = std::mem::take(&mut self.graphics);
        if !graphics.is_empty() {
            self.passthrough(&graphics, &mut images);
        }
        if !images.is_empty() {
            images.append(&mut self.frame);
            self.frame = images;
            self.placed = None;
        }
        self.flush()
    }

    fn landscape(&mut self, scene: &Arc<Scene>, patch: &crate::intro::Patch) -> io::Result<()> {
        if !self.active
            || self.repaint
            || !self.frame.is_empty()
            || !self.presented.ptr_eq(&Arc::downgrade(scene))
            || patch.screen()
                != (
                    usize::from(self.geometry.cols),
                    usize::from(self.geometry.rows),
                )
        {
            return Ok(());
        }
        if let Some(canvas) = &mut self.shown {
            ansi::landscape(canvas, patch, self.depth, &mut self.frame);
            if !self.frame.is_empty() {
                self.placed = None;
                return self.flush();
            }
        }
        Ok(())
    }

    fn flush(&mut self) -> io::Result<()> {
        if self.placed != Some(self.cursor) {
            match self.cursor {
                Some((col, row)) => {
                    let _ = write!(self.frame, "\x1b[{};{}H\x1b[?25h", row + 1, col + 1);
                }
                None => self.frame.extend_from_slice(b"\x1b[?25l"),
            }
            self.placed = Some(self.cursor);
        }
        if self.frame.is_empty() {
            return Ok(());
        }
        let mut bytes = Vec::with_capacity(self.frame.len() + SYNC_BEGIN.len() + SYNC_END.len());
        bytes.extend_from_slice(SYNC_BEGIN);
        if self.placed.flatten().is_some() {
            bytes.extend_from_slice(b"\x1b[?25l");
        }
        bytes.append(&mut self.frame);
        bytes.extend_from_slice(SYNC_END);
        self.emit(&bytes)
    }
}

fn kitty_animation() -> bool {
    std::env::var("TERM").as_deref() == Ok("xterm-kitty")
        || std::env::var_os("KITTY_WINDOW_ID").is_some()
}

fn lock<T>(core: &Mutex<T>) -> MutexGuard<'_, T> {
    core.lock().unwrap_or_else(|poison| poison.into_inner())
}

#[cfg(unix)]
type Saved = libc::termios;
#[cfg(windows)]
use super::windows::{Saved, geometry};

#[cfg(unix)]
fn enter_raw() -> io::Result<Saved> {
    let mut saved = unsafe { std::mem::zeroed::<libc::termios>() };
    if unsafe { libc::tcgetattr(libc::STDIN_FILENO, &mut saved) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let mut raw = saved;
    unsafe { libc::cfmakeraw(&mut raw) };
    if unsafe { libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, &raw) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(saved)
}

#[cfg(windows)]
use super::windows::enable as enter_raw;

#[cfg(unix)]
fn leave_raw(saved: &Saved) {
    unsafe { libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, saved) };
}

#[cfg(windows)]
use super::windows::restore as leave_raw;

struct Raw {
    saved: Saved,
}

impl Raw {
    fn enable() -> io::Result<Self> {
        let saved = enter_raw()?;
        *lock(&SAVED) = Some(saved);
        Ok(Self { saved })
    }
}

impl Drop for Raw {
    fn drop(&mut self) {
        leave_raw(&self.saved);
        *lock(&SAVED) = None;
    }
}

static SAVED: Mutex<Option<Saved>> = Mutex::new(None);
static ACTIVE_IMAGES: Mutex<Option<std::sync::Weak<Images>>> = Mutex::new(None);

pub(super) fn emergency_restore() {
    let saved = SAVED.try_lock().ok().and_then(|mut saved| saved.take());
    if let Some(saved) = saved {
        let mut out = io::stdout();
        if let Some(images) = ACTIVE_IMAGES
            .try_lock()
            .ok()
            .and_then(|slot| slot.as_ref().and_then(std::sync::Weak::upgrade))
        {
            let mut clear = Vec::new();
            if images.try_clear(&mut clear) {
                let _ = out.write_all(&clear);
            }
        }
        let _ = out.write_all(MOUSE_OFF);
        let _ = out.write_all(PASTE_EVENTS_OFF);
        let _ = out.write_all(MODES_OFF);
        let _ = out.write_all(LEAVE);
        let _ = out.flush();
        leave_raw(&saved);
    }
}

fn install_panic_restore() {
    static INSTALLED: std::sync::Once = std::sync::Once::new();
    INSTALLED.call_once(|| {
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            emergency_restore();
            previous(info);
        }));
    });
}

#[cfg(unix)]
fn geometry() -> Geometry {
    let mut size = unsafe { std::mem::zeroed::<libc::winsize>() };
    if unsafe { libc::ioctl(libc::STDOUT_FILENO, libc::TIOCGWINSZ, &mut size) } != 0
        || size.ws_col == 0
        || size.ws_row == 0
    {
        return Geometry {
            cols: 80,
            rows: 24,
            ..Geometry::default()
        };
    }
    let cell = |pixels: u16, cells: u16| if pixels == 0 { 0 } else { pixels / cells };
    Geometry {
        cols: size.ws_col,
        rows: size.ws_row,
        cell_width: cell(size.ws_xpixel, size.ws_col),
        cell_height: cell(size.ws_ypixel, size.ws_row),
    }
}

struct Backend {
    core: Arc<Mutex<Core>>,
}

impl TerminalBackend for Backend {
    fn refresh_size(&mut self) {}

    fn size(&self) -> Option<(u16, u16)> {
        let geometry = lock(&self.core).geometry;
        Some((geometry.cols, geometry.rows))
    }

    fn begin_frame(&mut self) -> io::Result<()> {
        lock(&self.core).begin();
        Ok(())
    }

    fn end_frame(&mut self) -> io::Result<()> {
        lock(&self.core).finish()
    }

    fn suspend(&mut self) -> io::Result<()> {
        lock(&self.core).release();
        Ok(())
    }

    fn resume(&mut self) -> io::Result<()> {
        lock(&self.core).acquire()
    }

    fn clear_canvas(&mut self) -> io::Result<()> {
        lock(&self.core).repaint = true;
        Ok(())
    }

    fn write_canvas(&mut self, _: Option<&Canvas>, canvas: &Canvas) -> io::Result<()> {
        lock(&self.core).write_canvas(canvas);
        Ok(())
    }

    fn print_above(&mut self, _: &[iocraft::Passthrough<'_>]) -> io::Result<()> {
        Ok(())
    }

    fn event_stream(&mut self) -> io::Result<BoxStream<'static, io::Result<TerminalEvent>>> {
        Ok(futures_util::stream::pending().boxed())
    }
}

pub(crate) struct Overlay {
    core: Arc<Mutex<Core>>,
}

impl Overlay {
    pub fn place_cursor(&self, scene: &Arc<Scene>, cursor: Option<(u16, u16)>) {
        let mut core = lock(&self.core);
        core.presented = Arc::downgrade(scene);
        core.cursor = cursor;
    }
}

pub(crate) struct Event {
    pub tick: bool,
    pub keys: Vec<Key>,
}

const FRAME_INTERVAL: Duration = Duration::from_millis(16);

pub(crate) struct Terminal {
    landscape: Option<crate::intro::Animation>,
    paint_at: Option<Instant>,
    stream_after: Option<Instant>,
    stream_pending: bool,
    feed_turn: bool,
    core: Arc<Mutex<Core>>,
    scenes: see::sync::Sender<Arc<Scene>>,
    input: async_channel::Receiver<io::Result<Vec<Key>>>,
    _reader: compio::runtime::JoinHandle<()>,
    renderer: compio::runtime::JoinHandle<io::Result<()>>,
}

impl Terminal {
    pub fn require_tty() -> io::Result<()> {
        use std::io::IsTerminal as _;
        if !io::stdin().is_terminal()
            || !io::stdout().is_terminal()
            || std::env::var("TERM").as_deref() == Ok("dumb")
        {
            Err(io::Error::other(
                "interactive mode needs a usable terminal on stdin and stdout",
            ))
        } else {
            Ok(())
        }
    }

    pub fn open() -> io::Result<Self> {
        #[cfg(unix)]
        let input = {
            use std::os::fd::AsFd as _;
            Input::open(io::stdin().as_fd())?
        };
        #[cfg(windows)]
        let input = Input::open()?;
        install_panic_restore();
        let mut state = Core::new(Box::new(io::stdout()));
        let (images, queue, wake) =
            Images::new(state.pass(), state.depth == crate::ink::Depth::None);
        Images::spawn_workers(&images, queue);
        *lock(&ACTIVE_IMAGES) = Some(Arc::downgrade(&images));
        state.images = Some(images.clone());
        state.set_geometry(geometry());
        let core = Arc::new(Mutex::new(state));
        lock(&core).acquire()?;
        let (keys, receiver) = async_channel::bounded(64);
        let reader = compio::runtime::spawn(read(input, keys, core.clone()));
        let (scenes, feed) = see::sync::channel(Arc::new(Scene::default()));
        let overlay = Arc::new(Overlay { core: core.clone() });
        let backend = Backend { core: core.clone() };
        let renderer = compio::runtime::spawn(async move {
            let mut root = element!(
                Screen(
                    scenes: Some(feed),
                    overlay: Some(overlay),
                    images: Some(images),
                    wake: Some(wake),
                )
            );
            root.render_loop()
                .backend(backend)
                .ignore_ctrl_c()
                .disable_mouse_capture()
                .await
        });
        let mut terminal = Self {
            landscape: None,
            paint_at: Some(Instant::now()),
            stream_after: None,
            stream_pending: false,
            feed_turn: false,
            core,
            scenes,
            input: receiver,
            _reader: reader,
            renderer,
        };
        if crate::settings::Settings::load().graphics_mode() == "text" {
            let _ = terminal.set_text_fallback(true);
        }
        Ok(terminal)
    }

    pub fn size(&self) -> io::Result<(usize, usize)> {
        let geometry = lock(&self.core).geometry;
        Ok((usize::from(geometry.cols), usize::from(geometry.rows)))
    }

    pub fn geometry(&self) -> Geometry {
        lock(&self.core).geometry
    }

    pub fn input_pending(&self) -> bool {
        !self.input.is_empty()
    }

    pub async fn event_or<T>(
        &mut self,
        maintenance: Option<Instant>,
        feed: impl Future<Output = T>,
    ) -> Either<io::Result<Event>, T> {
        let next = if self.feed_turn {
            select_biased! {
                item = feed.fuse() => Either::Right(item),
                event = self.event(maintenance).fuse() => Either::Left(event),
            }
        } else {
            select_biased! {
                event = self.event(maintenance).fuse() => Either::Left(event),
                item = feed.fuse() => Either::Right(item),
            }
        };
        self.feed_turn = matches!(next, Either::Left(_));
        next
    }

    pub async fn event(&mut self, maintenance: Option<Instant>) -> io::Result<Event> {
        let deadline = self.paint_at.into_iter().chain(maintenance).min();
        loop {
            let next = deadline
                .into_iter()
                .chain(self.landscape.as_ref().map(|art| art.next))
                .min();
            return select_biased! {
                result = (&mut self.renderer).fuse() => Err(match result {
                    Ok(Err(error)) => error,
                    _ => io::Error::other("the terminal renderer stopped"),
                }),
                keys = self.input.recv().fuse() => {
                    let mut keys = keys.map_err(|_| io::Error::new(io::ErrorKind::UnexpectedEof, "terminal input closed"))??;
                    while keys.len() < 64 && let Ok(next) = self.input.try_recv() {
                        keys.extend(next?);
                    }
                    self.paint_at = Some(Instant::now());
                    Ok(Event { keys, tick: maintenance.is_some_and(|at| Instant::now() >= at) })
                },
                _ = wait_until(next).fuse() => {
                    let now=Instant::now();
                    if deadline.is_none_or(|at|at>now) && let Some(art)=self.landscape.as_mut(){
                        let patch=art.tick(now);
                        lock(&self.core).landscape(&self.scenes.borrow(),&patch)?;
                        continue;
                    }
                    Ok(Event { tick: maintenance.is_some_and(|at| now >= at), keys: Vec::new() })
                },
            };
        }
    }

    pub(crate) fn landscape(&mut self, art: Option<crate::intro::Animation>) {
        self.landscape = art;
    }

    pub fn request_paint(&mut self, at: Instant) {
        self.paint_at = Some(self.paint_at.map_or(at, |pending| pending.min(at)));
    }

    pub fn coalesce(&mut self) {
        self.request_paint(Instant::now() + FRAME_INTERVAL);
    }

    pub fn coalesce_stream(&mut self) {
        self.stream_pending = true;
        self.request_paint(self.stream_after.unwrap_or_else(Instant::now));
    }

    pub fn paint_due(&self) -> bool {
        self.paint_at.is_some_and(|at| Instant::now() >= at)
    }

    pub fn draw(&mut self, frame: Frame) -> io::Result<()> {
        self.paint_at = None;
        if std::mem::take(&mut self.stream_pending) {
            self.stream_after = Some(Instant::now() + FRAME_INTERVAL);
        }
        let _ = self.scenes.send_if_modified(|scene| {
            if scene.frame == frame {
                return false;
            }
            *scene = Arc::new(Scene { frame });
            true
        });
        Ok(())
    }

    pub fn title(&mut self, title: Option<&str>) -> io::Result<()> {
        let mut core = lock(&self.core);
        let next = title.unwrap_or_default();
        if core.title.as_deref() == Some(next) || (core.title.is_none() && next.is_empty()) {
            return Ok(());
        }
        core.title = Some(next.to_owned());
        let sequence = format!("\x1b]0;{}\x07", safe(next));
        core.emit(sequence.as_bytes())
    }

    pub fn copy(&mut self, text: &str) -> io::Result<()> {
        crate::clipboard::write_with(
            text,
            |text| {
                let mut core = lock(&self.core);
                let sequence =
                    format!("\x1b]52;c;{}\x07", crate::terminal::base64(text.as_bytes()));
                let mut bytes = Vec::new();
                core.passthrough(sequence.as_bytes(), &mut bytes);
                core.emit(&bytes)
            },
            crate::clipboard::write_platform,
        )
    }

    pub fn mouse(&mut self, enabled: bool) -> io::Result<()> {
        let mut core = lock(&self.core);
        if core.mouse == enabled {
            return Ok(());
        }
        core.mouse = enabled;
        if !core.active {
            return Ok(());
        }
        core.emit(if enabled { MOUSE_ON } else { MOUSE_OFF })
    }

    pub fn set_text_fallback(&mut self, enabled: bool) -> io::Result<()> {
        lock(&self.core).set_text_fallback(enabled)?;
        self.request_paint(Instant::now());
        self.scenes.send_modify(|_| {});
        Ok(())
    }

    pub fn suspend<T>(&mut self, run: impl FnOnce() -> T) -> io::Result<T> {
        self.landscape = None;
        lock(&self.core).release();
        let result = run();
        lock(&self.core).acquire()?;
        self.request_paint(Instant::now());
        self.scenes.send_modify(|_| {});
        Ok(result)
    }

    #[cfg(unix)]
    pub fn background(&mut self) -> io::Result<()> {
        self.suspend(|| unsafe { libc::kill(0, libc::SIGTSTP) })
            .map(drop)
    }

    /// Windows consoles have no job control, so there is no shell to return to.
    #[cfg(windows)]
    pub fn background(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        *lock(&ACTIVE_IMAGES) = None;
        lock(&self.core).release();
    }
}

fn resize(core: &Mutex<Core>) {
    let mut core = lock(core);
    let previous = core.geometry;
    let mut next = geometry();
    if next.cell_width == 0 {
        next.cell_width = previous.cell_width;
        next.cell_height = previous.cell_height;
    }
    if (next.cols, next.rows) != (previous.cols, previous.rows) {
        core.repaint = true;
    }
    core.set_geometry(next);
}

async fn deliver(
    batch: io::Result<Vec<Key>>,
    keys: &async_channel::Sender<io::Result<Vec<Key>>>,
    core: &Mutex<Core>,
) -> bool {
    let batch = batch.map(|batch| {
        let mut core = lock(core);
        batch
            .into_iter()
            .filter(|key| match key {
                Key::Reply(reply) => {
                    core.reply(*reply);
                    false
                }
                _ => true,
            })
            .collect::<Vec<_>>()
    });
    let failed = batch.is_err();
    keys.send(batch).await.is_ok() && !failed
}

#[cfg(unix)]
async fn read(
    mut input: Input,
    keys: async_channel::Sender<io::Result<Vec<Key>>>,
    core: Arc<Mutex<Core>>,
) {
    let mut resized = Box::pin(compio::signal::unix::signal(libc::SIGWINCH).fuse());
    loop {
        let batch = select_biased! {
            batch = input.next().fuse() => batch,
            _ = resized.as_mut() => {
                resized = Box::pin(compio::signal::unix::signal(libc::SIGWINCH).fuse());
                resize(&core);
                Ok(Vec::new())
            }
        };
        if !deliver(batch, &keys, &core).await {
            return;
        }
    }
}

#[cfg(windows)]
async fn read(
    mut input: Input,
    keys: async_channel::Sender<io::Result<Vec<Key>>>,
    core: Arc<Mutex<Core>>,
) {
    loop {
        let batch = match input.next().await {
            Ok(Some(keys)) => Ok(keys),
            Ok(None) => {
                resize(&core);
                Ok(Vec::new())
            }
            Err(error) => Err(error),
        };
        if !deliver(batch, &keys, &core).await {
            return;
        }
    }
}

#[cfg(windows)]
struct Input {
    chunks: async_channel::Receiver<io::Result<super::windows::Chunk>>,
    decoder: crate::terminal::Decoder,
    last_byte: std::time::Instant,
}

#[cfg(windows)]
impl Input {
    fn open() -> io::Result<Self> {
        Ok(Self {
            chunks: super::windows::reader()?,
            decoder: crate::terminal::Decoder::default(),
            last_byte: std::time::Instant::now(),
        })
    }

    /// Yields decoded keys, or `None` when the console window changed size.
    async fn next(&mut self) -> io::Result<Option<Vec<Key>>> {
        use super::windows::Chunk;
        loop {
            let deadline = self
                .decoder
                .waiting_escape()
                .then(|| self.last_byte + std::time::Duration::from_millis(55));
            let keys = select_biased! {
                chunk = self.chunks.recv().fuse() => {
                    let chunk = chunk.map_err(|_| {
                        io::Error::new(io::ErrorKind::UnexpectedEof, "terminal input closed")
                    })??;
                    match chunk {
                        Chunk::Bytes(bytes) => {
                            self.last_byte = std::time::Instant::now();
                            self.decoder.feed(&bytes, false)
                        }
                        Chunk::Resized => return Ok(None),
                    }
                }
                _ = wait_until(deadline).fuse() => self.decoder.feed(&[], true),
            };
            if !keys.is_empty() {
                return Ok(Some(keys));
            }
        }
    }
}

#[cfg(unix)]
struct Input {
    tty: compio::runtime::fd::PollFd<std::fs::File>,
    decoder: crate::terminal::Decoder,
    last_byte: std::time::Instant,
}

#[cfg(unix)]
impl Input {
    fn open(inherited: std::os::fd::BorrowedFd<'_>) -> io::Result<Self> {
        use std::os::{
            fd::AsRawFd as _,
            unix::{
                ffi::OsStrExt as _,
                fs::{MetadataExt as _, OpenOptionsExt as _},
            },
        };
        let mut name = [0; libc::PATH_MAX as usize];
        let error =
            unsafe { libc::ttyname_r(inherited.as_raw_fd(), name.as_mut_ptr(), name.len()) };
        if error != 0 {
            return Err(io::Error::from_raw_os_error(error));
        }
        let name = unsafe { std::ffi::CStr::from_ptr(name.as_ptr()) };
        let tty = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NONBLOCK | libc::O_NOCTTY | libc::O_NOFOLLOW)
            .open(std::ffi::OsStr::from_bytes(name.to_bytes()))?;
        let actual = tty.metadata()?;
        let expected = std::fs::File::from(inherited.try_clone_to_owned()?).metadata()?;
        if (actual.dev(), actual.ino(), actual.rdev())
            != (expected.dev(), expected.ino(), expected.rdev())
        {
            return Err(io::Error::other(
                "the reopened input is not the inherited terminal",
            ));
        }
        Ok(Self {
            tty: compio::runtime::fd::PollFd::new(tty)?,
            decoder: crate::terminal::Decoder::default(),
            last_byte: std::time::Instant::now(),
        })
    }

    async fn next(&mut self) -> io::Result<Vec<Key>> {
        let mut bytes = [0; 8192];
        loop {
            let deadline = self
                .decoder
                .waiting_escape()
                .then(|| self.last_byte + std::time::Duration::from_millis(55));
            let keys = select_biased! {
                length = self.read(&mut bytes).fuse() => {
                    self.last_byte = std::time::Instant::now();
                    self.decoder.feed(&bytes[..length?], false)
                }
                _ = wait_until(deadline).fuse() => self.decoder.feed(&[], true),
            };
            if !keys.is_empty() {
                return Ok(keys);
            }
        }
    }

    async fn read(&self, bytes: &mut [u8]) -> io::Result<usize> {
        use std::io::Read as _;
        loop {
            match (&*self.tty).read(bytes) {
                Ok(0) => break,
                Ok(n) => return Ok(n),
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    self.tty.read_ready().await?;
                }
                Err(error) if error.raw_os_error() == Some(libc::EIO) => break,
                Err(error) => return Err(error),
            }
        }
        Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "terminal input closed",
        ))
    }
}

async fn wait_until(deadline: Option<std::time::Instant>) {
    match deadline {
        Some(deadline) if deadline <= Instant::now() => (),
        Some(deadline) => compio::time::sleep_until(deadline).await,
        None => std::future::pending().await,
    }
}

#[cfg(test)]
pub(crate) fn render(frame: &Frame) -> Canvas {
    let scene = Scene {
        frame: frame.clone(),
    };
    let mut element = element!(super::screen::Surface(scene: Some(Arc::new(scene))));
    element.render(Some(frame.width))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::ansi::hyperlink;

    struct Sink(Arc<Mutex<Vec<u8>>>);

    impl io::Write for Sink {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    fn core() -> (Core, Arc<Mutex<Vec<u8>>>) {
        let written = Arc::new(Mutex::new(Vec::new()));
        let mut core = Core::new(Box::new(Sink(written.clone())));
        core.active = true;
        core.multiplexer = Multiplexer::None;
        core.depth = crate::ink::Depth::True;
        (core, written)
    }

    #[compio::test]
    async fn review_tui_input_backlog_yields_feed_after_one_packet() -> io::Result<()> {
        let (mut state, _) = core();
        state.active = false;
        let (keys, input) = async_channel::unbounded();
        let (scenes, _latest) = see::sync::channel(Arc::new(Scene::default()));
        let mut term = Terminal {
            landscape: None,
            paint_at: None,
            stream_after: None,
            stream_pending: false,
            feed_turn: false,
            core: Arc::new(Mutex::new(state)),
            scenes,
            input,
            _reader: compio::runtime::spawn(std::future::pending()),
            renderer: compio::runtime::spawn(std::future::pending()),
        };
        for key in ['a', 'b', 'c'] {
            keys.try_send(Ok(vec![Key::Char(key); 64])).unwrap();
        }
        for key in ['a', 'b', 'c'] {
            let Either::Left(packet) = term.event_or(None, std::future::ready(())).await else {
                panic!("queued input takes priority after one stream packet");
            };
            assert_eq!(packet?.keys, vec![Key::Char(key); 64]);
            assert!(
                matches!(
                    term.event_or(None, std::future::ready(())).await,
                    Either::Right(())
                ),
                "feed must be eligible even with more input queued"
            );
        }
        Ok(())
    }

    #[compio::test]
    async fn stream_cadence_leads_immediately_and_input_preempts_a_single_trailing_frame()
    -> io::Result<()> {
        let (mut state, _) = core();
        state.active = false;
        let (keys, input) = async_channel::unbounded();
        let (scenes, latest) = see::sync::channel(Arc::new(Scene::default()));
        let mut term = Terminal {
            landscape: None,
            paint_at: None,
            stream_after: None,
            stream_pending: false,
            feed_turn: false,
            core: Arc::new(Mutex::new(state)),
            scenes,
            input,
            _reader: compio::runtime::spawn(std::future::pending()),
            renderer: compio::runtime::spawn(std::future::pending()),
        };
        let mut frame = Frame {
            width: 80,
            ..Frame::default()
        };
        term.draw(frame.clone())?;
        term.coalesce_stream();
        assert!(
            term.paint_due(),
            "the first stream update must not wait for a wheel or a full frame interval"
        );
        frame.cursor = Some((1, 1));
        term.draw(frame.clone())?;
        assert_eq!(latest.borrow().frame, frame);
        let trailing = term.stream_after.unwrap();
        term.coalesce_stream();
        term.coalesce_stream();
        assert_eq!(term.paint_at, Some(trailing));
        let wheel = Key::Wheel {
            up: true,
            row: 2,
            col: 4,
        };
        keys.try_send(Ok(vec![wheel.clone()])).unwrap();
        assert_eq!(term.event(None).await?.keys, [wheel]);
        assert!(term.paint_due());
        frame.cursor = Some((2, 1));
        term.draw(frame.clone())?;
        assert_eq!(latest.borrow().frame, frame);
        assert_eq!(term.paint_at, None);
        let after_wheel = term.stream_after;
        keys.try_send(Ok(vec![Key::Char('a')])).unwrap();
        assert_eq!(term.event(None).await?.keys, [Key::Char('a')]);
        frame.cursor = Some((3, 1));
        term.draw(frame.clone())?;
        assert_eq!(term.stream_after, after_wheel);
        assert_eq!(term.paint_at, None);
        term.stream_after = Some(Instant::now());
        term.coalesce_stream();
        assert!(term.paint_due());
        frame.cursor = Some((4, 1));
        term.draw(frame.clone())?;
        term.coalesce_stream();
        term.coalesce_stream();
        let trailing = compio::time::timeout(Duration::from_secs(1), term.event(None))
            .await
            .unwrap()?;
        assert!(trailing.keys.is_empty() && !trailing.tick && term.paint_due());
        frame.cursor = Some((5, 1));
        term.draw(frame.clone())?;
        assert_eq!(latest.borrow().frame, frame);
        assert_eq!(term.paint_at, None);
        Ok(())
    }

    #[compio::test]
    async fn stream_performance_idle_scene_needs_no_frame_until_input() -> io::Result<()> {
        let (mut state, _) = core();
        state.active = false;
        let (keys, input) = async_channel::unbounded();
        let (scenes, latest) = see::sync::channel(Arc::new(Scene::default()));
        let mut term = Terminal {
            landscape: None,
            paint_at: Some(Instant::now()),
            stream_after: None,
            stream_pending: false,
            feed_turn: false,
            core: Arc::new(Mutex::new(state)),
            scenes,
            input,
            _reader: compio::runtime::spawn(std::future::pending()),
            renderer: compio::runtime::spawn(std::future::pending()),
        };
        let mut frame = Frame {
            width: 80,
            cursor: Some((2, 1)),
            ..Frame::default()
        };
        assert!(term.paint_due());
        term.draw(frame.clone())?;
        assert_eq!(latest.borrow().frame, frame);
        assert!(
            !term.paint_due(),
            "an idle wake must not build another frame"
        );
        let maintenance = term.event(Some(Instant::now())).await?;
        assert!(maintenance.tick && maintenance.keys.is_empty());
        assert!(!term.paint_due());
        term.coalesce();
        let first = term.paint_at;
        term.coalesce();
        assert_eq!(term.paint_at, first);
        keys.try_send(Ok(vec![Key::Char('界')])).unwrap();
        assert_eq!(term.event(None).await?.keys, [Key::Char('界')]);
        assert!(term.paint_due());
        frame.cursor = Some((4, 1));
        term.draw(frame.clone())?;
        assert_eq!(latest.borrow().frame, frame);
        assert!(!term.paint_due());
        keys.try_send(Ok(Vec::new())).unwrap();
        assert!(term.event(None).await?.keys.is_empty());
        assert!(term.paint_due(), "a resize packet can be empty");
        Ok(())
    }

    fn canvas(text: &str) -> Canvas {
        let mut canvas = Canvas::new(8, 1);
        canvas.subview_mut(0, 0, 0, 0, 8, 1).set_text(
            0,
            0,
            text,
            iocraft::CanvasTextStyle::default(),
        );
        canvas
    }

    fn render_with(frame: &Frame, images: &Arc<Images>) -> Canvas {
        let scene = Arc::new(Scene {
            frame: frame.clone(),
        });
        let mut element = element!(super::super::screen::Surface(
            scene: Some(scene),
            images: Some(images.clone()),
        ));
        element.render(Some(frame.width))
    }

    fn graphics_commands(bytes: &[u8]) -> Vec<String> {
        let text = String::from_utf8_lossy(bytes);
        text.split("\x1b_G")
            .skip(1)
            .map(|command| {
                command
                    .split(['\x1b', ';'])
                    .next()
                    .unwrap_or_default()
                    .to_owned()
            })
            .collect()
    }

    #[test]
    fn header_mark_uses_kitty_without_moving_the_wordmark_or_losing_the_text_fallback() {
        use crate::graphics::kitty::{PLACEHOLDER, Passthrough};
        let app = crate::session::App::new(
            ycoding_client::Location {
                directory: "/sample".into(),
                workspace_id: None,
            },
            crate::launch::Selection::Home,
        );
        let (images, queue, _) = Images::new(Passthrough::None, false);
        let (mut core, written) = core();
        core.images = Some(images.clone());
        let frame = crate::view::frame(&app, (110, 24));
        let row = |canvas: &Canvas| crate::testing::Grid::from_canvas(canvas).rows().remove(1);
        let fallback = row(&render_with(&frame, &images));
        assert!(fallback.starts_with("  ▚▞  YCoding"), "{fallback}");
        assert!(queue.is_empty());
        core.set_graphics(Capability::Kitty);
        assert_eq!(row(&render_with(&frame, &images)), fallback);
        let mut commands = Vec::new();
        for _ in 0..5 {
            let canvas = render_with(&frame, &images);
            while let Ok(job) = queue.try_recv() {
                images.complete(job);
            }
            core.begin();
            core.write_canvas(&canvas);
            core.finish().unwrap();
            commands.extend(graphics_commands(&std::mem::take(
                &mut *written.lock().unwrap(),
            )));
        }
        let shown = row(&render_with(&frame, &images));
        assert_eq!(shown.matches(PLACEHOLDER).count(), 2, "{shown}");
        assert_eq!(
            crate::terminal::cell_width(shown.split_once("YCoding").unwrap().0),
            6
        );
        assert_eq!(
            shown.split_once("YCoding").unwrap().1,
            fallback.split_once("YCoding").unwrap().1
        );
        let landing = crate::view::frame(&app, (160, 48));
        let wordmark = row(&render_with(&landing, &images));
        assert_eq!(
            crate::terminal::cell_width(wordmark.split_once("YCoding").unwrap().0),
            8
        );
        assert_eq!(wordmark.matches(PLACEHOLDER).count(), 2);
        let mut workspace = app;
        workspace.switch("ses_brand".into());
        let tall = crate::view::frame(&workspace, (160, 48));
        let wide_text = crate::testing::grid(&tall).rows();
        assert!(wide_text[1].starts_with("  ▀█ █▀  YCoding"));
        for _ in 0..5 {
            let canvas = render_with(&tall, &images);
            while let Ok(job) = queue.try_recv() {
                images.complete(job);
            }
            core.begin();
            core.write_canvas(&canvas);
            core.finish().unwrap();
        }
        let rows = crate::testing::Grid::from_canvas(&render_with(&tall, &images)).rows();
        for text in &rows[..3] {
            assert_eq!(text.matches(PLACEHOLDER).count(), 5, "{text}");
        }
        assert_eq!(rows.join("").matches(PLACEHOLDER).count(), 15);
        assert_eq!(
            rows[1].split_once("YCoding").unwrap().1,
            wide_text[1].split_once("YCoding").unwrap().1
        );
        assert_eq!(
            crate::terminal::cell_width(rows[1].split_once("YCoding").unwrap().0),
            9
        );
        assert_eq!(
            commands
                .iter()
                .filter(|cmd| cmd.starts_with("a=t,f=100"))
                .count(),
            1
        );
        core.set_graphics(Capability::None);
        assert_eq!(row(&render_with(&frame, &images)), fallback);
        assert_eq!(
            crate::testing::Grid::from_canvas(&render_with(&tall, &images)).rows(),
            wide_text
        );
        let (mono, jobs, _) = Images::new(Passthrough::None, true);
        mono.set_capability(crate::graphics::store::Capability::Kitty { animation: false });
        assert_eq!(row(&render_with(&frame, &mono)), fallback);
        assert!(jobs.is_empty());
    }

    #[test]
    fn kitty_images_transmit_once_hide_under_dialogs_and_delete_only_owned_ids() {
        use crate::graphics::{
            Picture, Slice,
            decode::tests::{png_bytes, solid},
            store::Image,
        };
        use crate::terminal::{Ink, Line};
        let (mut core, written) = core();
        let (images, queue, _wake) = Images::new(crate::graphics::kitty::Passthrough::None, false);
        core.images = Some(images.clone());
        core.set_graphics(Capability::Kitty);
        let red = Image::new(Arc::from(png_bytes(&solid(40, 20, [200, 10, 10, 255]))));
        let broken = Image::new(Arc::from(&b"\x89PNG\r\n\x1a\nnot really"[..]));
        let frame = |covered: bool| {
            let mut lines = vec![Line::new("", Ink::Normal); 5];
            for (row, slice) in
                Slice::rows(Picture::Ready(red.clone()), "red.png", 1, 6, 3, [0, 0, 0]).enumerate()
            {
                lines[row] = Line::new("", Ink::Normal).with_images(40, vec![slice]);
                if covered && row == 1 {
                    let mut cells = crate::terminal::cells(&lines[row], 40);
                    for (offset, glyph) in " dialog ".chars().enumerate() {
                        cells[3 + offset] = (Default::default(), glyph.to_string());
                    }
                    lines[row].text = cells.iter().map(|(_, text)| text.as_str()).collect();
                    lines[row].spans = cells;
                }
            }
            lines[4] = Line::new("", Ink::Normal).with_images(
                40,
                Slice::rows(
                    Picture::Ready(broken.clone()),
                    "bad\x1b[2J.png",
                    0,
                    40,
                    1,
                    [0, 0, 0],
                )
                .collect(),
            );
            Frame {
                width: 40,
                lines,
                cursor: None,
            }
        };
        let mut draw = |frame: &Frame| {
            let canvas = render_with(frame, &images);
            while let Ok(job) = queue.try_recv() {
                images.complete(job);
            }
            written.lock().unwrap().clear();
            core.begin();
            core.write_canvas(&canvas);
            core.finish().unwrap();
            std::mem::take(&mut *written.lock().unwrap())
        };
        let mut history = Vec::new();
        let pending = draw(&frame(false));
        history.extend_from_slice(&pending);
        assert!(graphics_commands(&pending).is_empty());
        assert!(String::from_utf8_lossy(&pending).contains("Loading image…"));
        let mut shown = Vec::new();
        for _ in 0..3 {
            shown = draw(&frame(false));
            history.extend_from_slice(&shown);
            if !graphics_commands(&shown).is_empty() {
                break;
            }
        }
        let commands = graphics_commands(&shown);
        assert_eq!(
            commands
                .iter()
                .filter(|command| command.starts_with("a=t,f=100"))
                .count(),
            1,
            "{commands:?}"
        );
        assert!(
            commands
                .iter()
                .any(|command| command.starts_with("a=p,U=1,i=1,p=1,c=6,r=3"))
        );
        let placed = draw(&frame(false));
        assert!(graphics_commands(&placed).is_empty());
        let text = String::from_utf8_lossy(&placed).into_owned();
        assert_eq!(text.matches('\u{10EEEE}').count(), 18);
        assert!(text.contains("\u{10EEEE}\u{30d}\u{305}"));
        let history = String::from_utf8_lossy(&history);
        assert!(
            history.contains("▣ bad\\u{1b}[2J.png · Image data is"),
            "{history:?}"
        );
        assert!(!history.contains("\x1b[2J.png"));
        assert!(graphics_commands(&draw(&frame(false))).is_empty());
        let covered = draw(&frame(true));
        assert!(graphics_commands(&covered).is_empty());
        let covered = String::from_utf8_lossy(&covered);
        assert!(covered.contains("dialog"), "{covered:?}");
        assert!(!covered.contains("\u{10EEEE}\u{30d}\u{30d}"));
        let restored = draw(&frame(false));
        assert!(graphics_commands(&restored).is_empty());
        assert!(String::from_utf8_lossy(&restored).contains('\u{10EEEE}'));
        let mut cleared = Vec::new();
        assert!(images.clear(&mut cleared));
        assert_eq!(graphics_commands(&cleared), ["a=d,d=I,i=1,q=2"]);
    }

    #[test]
    fn resize_never_flushes_a_stale_scene_or_cursor_before_the_matching_repaint() {
        use crate::terminal::{Ink, Line};
        let (state, written) = core();
        let core = Arc::new(Mutex::new(state));
        let overlay = Arc::new(Overlay { core: core.clone() });
        let mut backend = Backend { core: core.clone() };
        let mut previous = None;
        let mut paint = |(cols, rows), (width, height), label: &str| {
            let scene = Arc::new(Scene {
                frame: Frame {
                    width,
                    lines: vec![Line::new(label, Ink::Normal); height],
                    cursor: Some((width as u16 - 1, height as u16 - 1)),
                },
            });
            let mut element = element!(super::super::screen::Surface(
                scene: Some(scene.clone()),
                overlay: Some(overlay.clone()),
            ));
            let size = Geometry {
                cols,
                rows,
                cell_width: 10,
                cell_height: 21,
            };
            {
                let mut state = lock(&core);
                if state.geometry != size {
                    state.repaint = true;
                }
                state.set_geometry(size);
            }
            backend.begin_frame().unwrap();
            let canvas = element.render(Some(usize::from(cols)));
            if previous.as_ref() != Some(&canvas) {
                backend.write_canvas(previous.as_ref(), &canvas).unwrap();
            }
            previous = Some(canvas);
            backend.end_frame().unwrap();
            String::from_utf8(std::mem::take(&mut *written.lock().unwrap())).unwrap()
        };
        let first = paint((168, 48), (168, 48), "wide");
        assert!(first.contains("\x1b[48;168H\x1b[?25h"));
        let mixed = paint((80, 24), (168, 48), "wide");
        assert!(
            mixed.is_empty(),
            "flushed a stale scene: {} rows, out-of-bounds cursor: {}",
            mixed.matches("wide").count(),
            mixed.contains("\x1b[48;168H")
        );
        let compact = paint((80, 24), (80, 24), "compact");
        assert_eq!(compact.matches("compact").count(), 24);
        assert!(compact.contains("\x1b[H\x1b[2J") && compact.contains("\x1b[24;80H\x1b[?25h"));
        assert!(paint((80, 48), (80, 24), "compact").is_empty());
        let taller = paint((80, 48), (80, 48), "tall");
        assert_eq!(taller.matches("tall").count(), 48);
        assert!(paint((60, 48), (80, 48), "tall").is_empty());
        let narrow = paint((60, 48), (60, 48), "tall");
        assert_eq!(narrow.matches("tall").count(), 48);
        assert!(narrow.contains("\x1b[48;60H\x1b[?25h"));
        assert!(paint((60, 48), (60, 48), "tall").is_empty());
    }

    #[test]
    fn unchanged_frames_emit_nothing_and_cursor_moves_alone() {
        let (mut core, written) = core();
        core.begin();
        core.write_canvas(&canvas("hello"));
        core.finish().unwrap();
        let first = written.lock().unwrap().len();
        assert!(first > 0);
        core.begin();
        core.finish().unwrap();
        assert_eq!(written.lock().unwrap().len(), first);
        core.cursor = Some((2, 0));
        core.begin();
        core.finish().unwrap();
        let tail = written.lock().unwrap()[first..].to_vec();
        assert_eq!(tail, b"\x1b[?2026h\x1b[?25l\x1b[1;3H\x1b[?25h\x1b[?2026l");
    }

    #[test]
    fn graphics_bytes_flush_without_a_canvas_change() {
        let (mut core, written) = core();
        core.begin();
        core.write_canvas(&canvas("img"));
        core.finish().unwrap();
        let first = written.lock().unwrap().len();
        core.graphics
            .extend_from_slice(b"\x1b_Ga=d,d=i,i=7,p=1\x1b\\");
        core.begin();
        core.finish().unwrap();
        let tail = String::from_utf8(written.lock().unwrap()[first..].to_vec()).unwrap();
        assert!(tail.starts_with("\x1b[?2026h"));
        assert!(tail.contains("\x1b_Ga=d,d=i,i=7,p=1\x1b\\"));
        assert!(tail.ends_with("\x1b[?2026l"));
    }

    #[test]
    fn released_terminal_repaints_everything_after_resume() {
        let (mut core, written) = core();
        core.begin();
        core.write_canvas(&canvas("screen"));
        core.finish().unwrap();
        core.raw = None;
        core.active = false;
        core.repaint = true;
        core.active = true;
        let first = written.lock().unwrap().len();
        core.begin();
        core.finish().unwrap();
        let tail = String::from_utf8(written.lock().unwrap()[first..].to_vec()).unwrap();
        assert!(tail.contains("screen"));
    }

    #[test]
    fn tmux_passthrough_doubles_escapes() {
        let (mut core, _) = core();
        core.multiplexer = Multiplexer::Tmux;
        let mut out = Vec::new();
        core.passthrough(b"\x1b_Gi=1\x1b\\", &mut out);
        assert_eq!(out, b"\x1bPtmux;\x1b\x1b_Gi=1\x1b\x1b\\\x1b\\");
    }

    #[test]
    fn probe_replies_settle_capabilities() {
        use crate::terminal::Reply;
        let (mut core, _) = core();
        core.probe_pending = true;
        core.reply(Reply::CellSize {
            width: 9,
            height: 18,
        });
        core.reply(Reply::DeviceAttributes);
        assert_eq!(core.support, Capability::None);
        assert_eq!(
            (core.geometry.cell_width, core.geometry.cell_height),
            (9, 18)
        );
        core.reply(Reply::Graphics {
            id: 16_777_215,
            ok: true,
            feature: None,
            placeholders: false,
        });
        assert_eq!(core.support, Capability::Kitty);
    }

    #[test]
    fn hyperlink_targets_cannot_inject_sequences() {
        let mut out = Vec::new();
        hyperlink(&mut out, Some("https://a.test/\x1b]0;x\x07"));
        assert_eq!(out, b"\x1b]8;;https://a.test/%1B]0;x%07\x1b\\");
    }

    #[cfg(unix)]
    #[compio::test]
    async fn terminal_input_wakes_without_a_frame_tick_and_keeps_packet_order() -> io::Result<()> {
        use std::{
            io::Write as _,
            os::fd::{AsFd as _, AsRawFd as _, FromRawFd as _},
        };
        let (mut master, mut slave) = (-1, -1);
        if unsafe {
            libc::openpty(
                &mut master,
                &mut slave,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        } != 0
        {
            return Err(io::Error::last_os_error());
        }
        let mut master = unsafe { std::fs::File::from_raw_fd(master) };
        let slave = unsafe { std::fs::File::from_raw_fd(slave) };
        let mut settings = std::mem::MaybeUninit::<libc::termios>::uninit();
        if unsafe { libc::tcgetattr(slave.as_raw_fd(), settings.as_mut_ptr()) } != 0 {
            return Err(io::Error::last_os_error());
        }
        let mut settings = unsafe { settings.assume_init() };
        unsafe { libc::cfmakeraw(&mut settings) };
        if unsafe { libc::tcsetattr(slave.as_raw_fd(), libc::TCSANOW, &settings) } != 0 {
            return Err(io::Error::last_os_error());
        }
        let bound = std::time::Duration::from_secs(1);
        let mut input = Input::open(slave.as_fd())?;
        let flags = unsafe { libc::fcntl(slave.as_raw_fd(), libc::F_GETFL) };
        assert!(flags >= 0 && flags & libc::O_NONBLOCK == 0);

        let timed_out = |_| io::Error::from(io::ErrorKind::TimedOut);
        master.write_all(b"a\x1b[<64;4;8M\x1b[20")?;
        let keys = compio::time::timeout(bound, input.next())
            .await
            .map_err(timed_out)??;
        assert!(matches!(
            keys.as_slice(),
            [
                Key::Char('a'),
                Key::Wheel {
                    up: true,
                    col: 3,
                    row: 7
                }
            ]
        ));
        master.write_all(b"0~\x03paste\x1b[201~b\x1b")?;
        let keys = compio::time::timeout(bound, input.next())
            .await
            .map_err(timed_out)??;
        assert!(
            matches!(keys.as_slice(), [Key::Paste(text), Key::Char('b')] if text == "\x03paste")
        );
        assert!(matches!(
            compio::time::timeout(bound, input.next())
                .await
                .map_err(timed_out)??
                .as_slice(),
            [Key::Escape]
        ));

        // Real raw PTY packets keep legacy ETX and XTerm streams unverified.
        master.write_all(b"\x03\x03\x1b[27;5;99~")?;
        assert_eq!(
            compio::time::timeout(bound, input.next())
                .await
                .map_err(timed_out)??,
            [Key::Ctrl('c'), Key::Ctrl('c'), Key::Ctrl('c')]
        );
        // A Kitty query reply establishes that omitted event types mean Press.
        master.write_all(b"\x1b[?7u\x1b[99;5u\x1b[99;5:2u\x1b[99;5:2u")?;
        assert_eq!(
            compio::time::timeout(bound, input.next())
                .await
                .map_err(timed_out)??,
            [Key::CtrlCPress]
        );
        master.write_all(b"\x1b[99;5:3u\x1b[99;5u")?;
        assert_eq!(
            compio::time::timeout(bound, input.next())
                .await
                .map_err(timed_out)??,
            [Key::CtrlCPress]
        );

        master.write_all(b"\x1b[O\x1b[I")?;
        assert_eq!(
            compio::time::timeout(bound, input.next())
                .await
                .map_err(timed_out)??,
            [Key::Focus(false), Key::Focus(true)]
        );

        drop(master);
        assert_eq!(
            compio::time::timeout(bound, input.next())
                .await
                .map_err(timed_out)?
                .unwrap_err()
                .kind(),
            io::ErrorKind::UnexpectedEof
        );
        Ok(())
    }

    #[test]
    fn terminal_modes_restore_in_reverse_and_add_paste_events() {
        let modes = [
            ("\x1b[?2004h", "\x1b[?2004l"),
            ("\x1b[?1004h", "\x1b[?1004l"),
            ("\x1b[?2031h", "\x1b[?2031l"),
            ("\x1b[>7u\x1b[?u", "\x1b[<u"),
            ("\x1b[>4;1m", "\x1b[>4;0m"),
        ];
        let on = modes
            .iter()
            .map(|(on, _)| *on)
            .collect::<String>()
            .replace("\x1b[?2031h", "\x1b[?2031h\x1b[?996n");
        let off = modes.iter().rev().map(|(_, off)| *off).collect::<String>();
        assert_eq!(MODES_ON, on.as_bytes());
        assert_eq!(MODES_OFF, off.as_bytes());
        assert_eq!(PASTE_EVENTS_ON, b"\x1b[?5522h");
        assert_eq!(PASTE_EVENTS_OFF, b"\x1b[?5522l");
        assert_eq!(MOUSE_ON, b"\x1b[?1000h\x1b[?1002h\x1b[?1003h\x1b[?1006h");
        assert_eq!(MOUSE_OFF, b"\x1b[?1006l\x1b[?1003l\x1b[?1002l\x1b[?1000l");
    }

    #[test]
    fn release_clears_owned_kitty_images_and_text_fallback_toggles_cleanly() {
        use crate::graphics::{
            Picture, Slice,
            decode::tests::{png_bytes, solid},
            kitty::{PLACEHOLDER, Passthrough},
            store::Image,
        };
        use crate::terminal::{Ink, Line};
        let (mut core, written) = core();
        let (images, queue, _) = Images::new(Passthrough::None, false);
        core.images = Some(images.clone());
        core.set_graphics(Capability::Kitty);
        let red = Image::new(Arc::from(png_bytes(&solid(24, 12, [210, 40, 40, 255]))));
        let frame = Frame {
            width: 30,
            lines: Slice::rows(Picture::Ready(red), "thumb.png", 1, 12, 2, [0, 0, 0])
                .map(|slice| Line::new("", Ink::Normal).with_images(30, vec![slice]))
                .collect(),
            cursor: None,
        };
        for _ in 0..4 {
            let canvas = render_with(&frame, &images);
            while let Ok(job) = queue.try_recv() {
                images.complete(job);
            }
            core.begin();
            core.write_canvas(&canvas);
            core.finish().unwrap();
        }
        let placed = render_with(&frame, &images);
        let placed_text = crate::testing::Grid::from_canvas(&placed).rows().join("\n");
        assert!(placed_text.contains(PLACEHOLDER), "{placed_text}");

        written.lock().unwrap().clear();
        core.set_text_fallback(true).unwrap();
        let cleared_on_fallback = String::from_utf8_lossy(&written.lock().unwrap()).into_owned();
        assert_eq!(
            graphics_commands(cleared_on_fallback.as_bytes()),
            ["a=d,d=I,i=1,q=2"]
        );
        let text_only = render_with(&frame, &images);
        let text_only_rows = crate::testing::Grid::from_canvas(&text_only)
            .rows()
            .join("\n");
        assert!(!text_only_rows.contains(PLACEHOLDER), "{text_only_rows}");
        assert!(text_only_rows.contains("▣ thumb.png"), "{text_only_rows}");

        core.set_text_fallback(false).unwrap();
        for _ in 0..4 {
            let canvas = render_with(&frame, &images);
            while let Ok(job) = queue.try_recv() {
                images.complete(job);
            }
            core.begin();
            core.write_canvas(&canvas);
            core.finish().unwrap();
        }
        let restored = crate::testing::Grid::from_canvas(&render_with(&frame, &images))
            .rows()
            .join("\n");
        assert!(restored.contains(PLACEHOLDER), "{restored}");
        written.lock().unwrap().clear();
        core.release();
        let released = String::from_utf8_lossy(&written.lock().unwrap()).into_owned();
        assert!(
            graphics_commands(released.as_bytes())
                .iter()
                .any(|cmd| cmd.starts_with("a=d,d=I,i=")),
            "suspend/release must delete owned Kitty images: {released:?}"
        );
        assert!(released.contains(std::str::from_utf8(MOUSE_OFF).unwrap()));
        assert!(released.contains(std::str::from_utf8(MODES_OFF).unwrap()));
        assert!(released.contains(std::str::from_utf8(LEAVE).unwrap()));
        assert!(!released.contains("d=a") && !released.contains("d=A"));
        assert!(!core.active);
        assert!(core.shown.is_none());
    }

    #[test]
    fn release_passthrough_wraps_pending_graphics_and_narrow_fallback_stays_within_slice() {
        use crate::graphics::{
            Picture, Slice,
            decode::tests::{png_bytes, solid},
            kitty::{PLACEHOLDER, Passthrough},
            store::Image,
        };
        use crate::terminal::{Ink, Line};
        let (mut core, written) = core();
        core.multiplexer = Multiplexer::Tmux;
        let (images, queue, _) = Images::new(Passthrough::Tmux, false);
        core.images = Some(images.clone());
        core.set_graphics(Capability::Kitty);
        let red = Image::new(Arc::from(png_bytes(&solid(24, 12, [210, 40, 40, 255]))));
        let frame = Frame {
            width: 30,
            lines: Slice::rows(Picture::Ready(red), "thumb.png", 1, 6, 2, [0, 0, 0])
                .map(|slice| Line::new("", Ink::Normal).with_images(30, vec![slice]))
                .collect(),
            cursor: None,
        };
        for _ in 0..4 {
            let canvas = render_with(&frame, &images);
            while let Ok(job) = queue.try_recv() {
                images.complete(job);
            }
            core.begin();
            core.write_canvas(&canvas);
            core.finish().unwrap();
        }
        let placed = crate::testing::Grid::from_canvas(&render_with(&frame, &images))
            .rows()
            .join("\n");
        assert!(placed.contains(PLACEHOLDER), "{placed}");

        written.lock().unwrap().clear();
        core.set_text_fallback(true).unwrap();
        let cleared = String::from_utf8_lossy(&written.lock().unwrap()).into_owned();
        assert!(
            cleared.contains("\x1bPtmux;\x1b\x1b_Ga=d,d=I,i=1,q=2\x1b\x1b\\\x1b\\"),
            "tmux fallback clear must wrap owned image delete: {cleared:?}"
        );
        let narrow_rows = crate::testing::Grid::from_canvas(&render_with(&frame, &images)).rows();
        assert!(
            !narrow_rows.join("\n").contains(PLACEHOLDER),
            "{narrow_rows:?}"
        );
        assert!(
            narrow_rows[0].starts_with(" ▣ thu… "),
            "narrow 6-col slice must fit fallback label inside its slice: {:?}",
            narrow_rows[0]
        );

        core.set_text_fallback(false).unwrap();
        for _ in 0..4 {
            let canvas = render_with(&frame, &images);
            while let Ok(job) = queue.try_recv() {
                images.complete(job);
            }
            core.begin();
            core.write_canvas(&canvas);
            core.finish().unwrap();
        }
        core.graphics
            .extend_from_slice(b"\x1b_Ga=d,d=i,i=7,p=1\x1b\\");
        written.lock().unwrap().clear();
        core.release();
        let released = String::from_utf8_lossy(&written.lock().unwrap()).into_owned();
        let owned_pos = released
            .find("\x1bPtmux;\x1b\x1b_Ga=d,d=I,i=")
            .unwrap_or_else(|| panic!("release must wrap owned image delete: {released:?}"));
        let pending_pos = released
            .find("\x1bPtmux;\x1b\x1b_Ga=d,d=i,i=7,p=1\x1b\x1b\\\x1b\\")
            .unwrap_or_else(|| panic!("release must wrap queued graphics in tmux: {released:?}"));
        let mouse_pos = released
            .find(std::str::from_utf8(MOUSE_OFF).unwrap())
            .unwrap_or_else(|| panic!("release must emit MOUSE_OFF: {released:?}"));
        let modes_pos = released
            .find(std::str::from_utf8(MODES_OFF).unwrap())
            .unwrap_or_else(|| panic!("release must emit MODES_OFF: {released:?}"));
        let leave_pos = released
            .find(std::str::from_utf8(LEAVE).unwrap())
            .unwrap_or_else(|| panic!("release must emit LEAVE: {released:?}"));
        assert!(owned_pos < pending_pos);
        assert!(pending_pos < mouse_pos);
        assert!(mouse_pos < modes_pos);
        assert!(modes_pos < leave_pos);
        assert!(!released.contains("d=a") && !released.contains("d=A"));
        assert!(!core.active);
        assert!(core.shown.is_none());
    }

    #[test]
    fn screen_multiplexer_disables_kitty_probes_and_animation_feature_reply_sets_flag() {
        use crate::graphics::kitty::Passthrough;
        use crate::terminal::Reply;
        let (mut core, _) = core();
        let (images, _, _) = Images::new(Passthrough::None, false);
        core.images = Some(images.clone());
        core.probe_pending = true;
        core.reply(Reply::Graphics {
            id: 16_777_215,
            ok: true,
            feature: None,
            placeholders: false,
        });
        core.reply(Reply::Graphics {
            id: 16_777_214,
            ok: true,
            feature: Some(b'f'),
            placeholders: false,
        });
        assert_eq!(core.support, Capability::Kitty);
        assert!(core.kitty_animation_supported);

        let (mut screen_core, _) = self::core();
        screen_core.multiplexer = Multiplexer::Screen;
        let mut probe = Vec::new();
        screen_core.append_probes(&mut probe);
        let probe_text = String::from_utf8_lossy(&probe);
        assert!(!probe_text.contains("\x1b_G"), "{probe_text:?}");
        assert_eq!(screen_core.support, Capability::None);
    }

    #[test]
    fn overlay_picture_renders_kitty_placeholders_and_preserves_text_in_fallback() {
        use crate::graphics::{
            Picture, Slice,
            decode::tests::{png_bytes, solid},
            kitty::{PLACEHOLDER, Passthrough},
            store::Image,
        };
        use crate::terminal::{Ink, Line};
        let (mut core, written) = core();
        let (images, queue, _) = Images::new(Passthrough::None, false);
        core.images = Some(images.clone());
        core.set_graphics(Capability::Kitty);
        let plot = Image::new(Arc::from(png_bytes(&solid(24, 12, [144, 184, 255, 255]))));
        let frame = Frame {
            width: 30,
            lines: Slice::rows(Picture::Overlay(plot), "chart", 2, 6, 2, [14, 16, 25])
                .map(|slice| Line::new("  ⣿⣶⣤⣀", Ink::Normal).with_overlay_images(vec![slice]))
                .collect(),
            cursor: None,
        };
        for _ in 0..4 {
            let canvas = render_with(&frame, &images);
            while let Ok(job) = queue.try_recv() {
                images.complete(job);
            }
            core.begin();
            core.write_canvas(&canvas);
            core.finish().unwrap();
        }
        let kitty_grid = crate::testing::Grid::from_canvas(&render_with(&frame, &images))
            .rows()
            .join("\n");
        assert!(kitty_grid.contains(PLACEHOLDER), "{kitty_grid}");

        core.set_text_fallback(true).unwrap();
        let text_grid = crate::testing::Grid::from_canvas(&render_with(&frame, &images))
            .rows()
            .join("\n");
        assert!(!text_grid.contains(PLACEHOLDER), "{text_grid}");
        assert!(text_grid.contains("⣿⣶⣤⣀"), "{text_grid}");

        core.set_text_fallback(false).unwrap();
        core.set_graphics(Capability::None);
        let non_kitty_grid = crate::testing::Grid::from_canvas(&render_with(&frame, &images))
            .rows()
            .join("\n");
        assert!(!non_kitty_grid.contains(PLACEHOLDER), "{non_kitty_grid}");
        assert!(non_kitty_grid.contains("⣿⣶⣤⣀"), "{non_kitty_grid}");

        written.lock().unwrap().clear();
        core.release();
        let released = String::from_utf8_lossy(&written.lock().unwrap()).into_owned();
        assert!(!released.contains("d=a") && !released.contains("d=A"));
    }
}
