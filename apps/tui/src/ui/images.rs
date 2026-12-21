use crate::graphics::{
    Picture, SCOPE, Slice,
    decode::{self, Limits},
    kitty::{self, Passthrough},
    store::{Budget, Capability, Job, Request, Store, Want},
};
use iocraft::{CanvasTextStyle, Color, prelude::*};
use std::sync::{Arc, Mutex, MutexGuard, Weak};

const FIRST_ID: u32 = 1;
const WORKERS: usize = 2;

pub(super) enum Layer<'a> {
    OverText,
    Replace(&'a [bool]),
}

pub(crate) struct Images {
    store: Mutex<Store>,
    state: Mutex<State>,
    jobs: async_channel::Sender<Job>,
    wake: async_channel::Sender<()>,
}

#[derive(Clone, Copy)]
struct State {
    cell: (u16, u16),
    monochrome: bool,
    text_fallback: bool,
    pass: Passthrough,
}

fn lock<T>(value: &Mutex<T>) -> MutexGuard<'_, T> {
    value.lock().unwrap_or_else(|poison| poison.into_inner())
}

impl Images {
    pub(crate) fn new(
        pass: Passthrough,
        monochrome: bool,
    ) -> (
        Arc<Self>,
        async_channel::Receiver<Job>,
        async_channel::Receiver<()>,
    ) {
        let (jobs, queue) = async_channel::bounded(Budget::DEFAULT.jobs);
        let (wake, woken) = async_channel::bounded(1);
        let images = Arc::new(Self {
            store: Mutex::new(Store::new(
                Limits::DEFAULT,
                Budget::DEFAULT,
                FIRST_ID,
                &SCOPE,
            )),
            state: Mutex::new(State {
                cell: decode::DEFAULT_CELL,
                monochrome,
                text_fallback: false,
                pass,
            }),
            jobs,
            wake,
        });
        (images, queue, woken)
    }

    pub(crate) fn spawn_workers(images: &Arc<Self>, queue: async_channel::Receiver<Job>) {
        for index in 0..WORKERS {
            let queue = queue.clone();
            let images = Arc::downgrade(images);
            let _ = std::thread::Builder::new()
                .name(format!("ycoding-images-{index}"))
                .spawn(move || work(&images, &queue));
        }
    }

    pub(crate) fn set_capability(&self, capability: Capability) {
        lock(&self.store).set_capability(capability);
        let _ = self.wake.try_send(());
    }

    pub(crate) fn set_text_fallback(&self, enabled: bool) {
        let mut state = lock(&self.state);
        if state.text_fallback == enabled {
            return;
        }
        state.text_fallback = enabled;
        let _ = self.wake.try_send(());
    }

    pub(crate) fn set_cell(&self, cell: (u16, u16)) {
        if cell.0 == 0 || cell.1 == 0 {
            return;
        }
        let mut state = lock(&self.state);
        if state.cell != cell {
            state.cell = cell;
            let _ = self.wake.try_send(());
        }
    }

    pub(crate) fn complete(&self, job: Job) {
        if lock(&self.store).start(job.ticket()) {
            let done = job.run();
            lock(&self.store).complete(done);
        }
        let _ = self.wake.try_send(());
    }

    pub(crate) fn begin_frame(&self) {
        lock(&self.store).begin_frame();
    }

    pub(crate) fn dispatch(&self) {
        let mut store = lock(&self.store);
        for job in store.take_jobs() {
            let ticket = job.ticket();
            if self.jobs.try_send(job).is_err() {
                store.abandon(ticket);
            }
        }
    }

    pub(crate) fn flush(&self, out: &mut Vec<u8>) -> bool {
        let pass = lock(&self.state).pass;
        let mut store = lock(&self.store);
        let wrote = store.end_frame(out, pass);
        if store.take_deferred() {
            let _ = self.wake.try_send(());
        }
        wrote
    }

    pub(crate) fn reset(&self) {
        lock(&self.store).reset();
    }

    pub(crate) fn clear(&self, out: &mut Vec<u8>) -> bool {
        let pass = lock(&self.state).pass;
        lock(&self.store).clear_owned(out, pass)
    }

    pub(crate) fn try_clear(&self, out: &mut Vec<u8>) -> bool {
        let Ok(state) = self.state.try_lock() else {
            return false;
        };
        let pass = state.pass;
        drop(state);
        let Ok(mut store) = self.store.try_lock() else {
            return false;
        };
        store.clear_owned(out, pass)
    }

    pub(crate) fn draw(
        &self,
        canvas: &mut CanvasSubviewMut<'_>,
        x: isize,
        y: isize,
        slice: &Slice,
        layer: Layer<'_>,
    ) {
        let state = *lock(&self.state);
        let plain = state.monochrome || state.text_fallback;
        let visible = match layer {
            Layer::OverText if plain || !lock(&self.store).supports_kitty() => return,
            Layer::OverText => None,
            Layer::Replace(cells) => Some(cells),
        };
        let whole = visible.is_none_or(|cells| cells.iter().all(|&shown| shown));
        let shown =
            |col: usize| visible.is_none_or(|cells| cells.get(col).copied().unwrap_or(false));
        if plain {
            if slice.row == 0 && whole {
                label(canvas, x, y, slice, &slice.label);
            }
            return;
        }
        let want = Want {
            crop: slice.crop,
            cols: slice.cols,
            rows: slice.rows,
            cell_px: state.cell,
            background: slice.background,
        };
        let request = match &slice.picture {
            Picture::Ready(image) | Picture::Overlay(image) => {
                lock(&self.store).request(image, want)
            }
            Picture::Attachment(_) => Request::Pending,
            Picture::Missing(reason) => {
                if slice.row == 0 && whole {
                    label(canvas, x, y, slice, &format!("{} · {reason}", slice.label));
                }
                return;
            }
        };
        let background = |[r, g, b]: [u8; 3]| Color::Rgb { r, g, b };
        match request {
            Request::Placeholder(id) => {
                let (r, g, b) = kitty::id_color(id);
                let style = ink(Color::Rgb { r, g, b });
                for col in (0..slice.cols).filter(|&col| shown(usize::from(col))) {
                    if let Some(cell) = kitty::placeholder(slice.row, col) {
                        canvas.set_text(x + col as isize, y, &cell, style);
                    }
                }
            }
            _ if visible.is_none() => {}
            Request::Fallback(cells) => {
                let Some(row) = cells.get(usize::from(slice.row)) else {
                    return;
                };
                for (col, &(top, bottom)) in row
                    .iter()
                    .enumerate()
                    .take(usize::from(slice.cols))
                    .filter(|&(col, _)| shown(col))
                {
                    let at = x + col as isize;
                    canvas.set_background_color(at, y, 1, 1, background(bottom));
                    canvas.set_text(at, y, "▀", ink(background(top)));
                }
            }
            Request::Pending if whole => {
                canvas.set_background_color(
                    x,
                    y,
                    usize::from(slice.cols),
                    1,
                    background(slice.background),
                );
                if slice.row == slice.rows / 2 {
                    label(canvas, x, y, slice, "Loading image…");
                }
            }
            Request::Pending => {}
            Request::Failed(refusal) => {
                if slice.row == 0 && whole {
                    label(canvas, x, y, slice, &format!("{} · {refusal}", slice.label));
                }
            }
        }
    }
}

fn label(canvas: &mut CanvasSubviewMut<'_>, x: isize, y: isize, slice: &Slice, text: &str) {
    let text = crate::terminal::safe(&format!("▣ {text}"));
    let fitted = fit(&text, usize::from(slice.cols));
    canvas.set_text(
        x,
        y,
        &fitted,
        ink(crate::ui::screen::color(crate::chrome::SUBDUED)),
    );
}

fn ink(color: Color) -> CanvasTextStyle {
    let mut style = CanvasTextStyle::default();
    style.color = Some(color);
    style
}

fn fit(text: &str, room: usize) -> String {
    use unicode_segmentation::UnicodeSegmentation as _;
    if crate::terminal::cell_width(text) <= room {
        return text.to_owned();
    }
    let mut used = 1;
    let mut kept = String::new();
    for part in text.graphemes(true) {
        let cells = crate::terminal::cell_width(part);
        if used + cells > room {
            break;
        }
        used += cells;
        kept.push_str(part);
    }
    if room > 0 {
        kept.push('…');
    }
    kept
}

fn work(images: &Weak<Images>, queue: &async_channel::Receiver<Job>) {
    while let Ok(job) = queue.recv_blocking() {
        let Some(images) = images.upgrade() else {
            return;
        };
        images.complete(job);
    }
}
