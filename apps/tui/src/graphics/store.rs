use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;

use super::decode::{self, Cells, Decoded, Limits, PixelRect, QUEUE, Refusal, Rendered};
use super::kitty::{self, Command, Ids, ImageId, Passthrough, PlacementId};

pub(crate) type Key = [u8; 32];

const IDLE_FRAMES: u64 = 256;
const FAILED_WEIGHT: u64 = 1024;
const INFINITE_LOOPS: u32 = 1;

#[derive(Clone, Debug)]
pub(crate) struct Image {
    key: Key,
    bytes: Arc<[u8]>,
}

impl Image {
    pub(crate) fn new(bytes: Arc<[u8]>) -> Self {
        let mut key = [0; 32];
        key.copy_from_slice(ring::digest::digest(&ring::digest::SHA256, &bytes).as_ref());
        Self { key, bytes }
    }

    pub(crate) fn key(&self) -> Key {
        self.key
    }

    pub(crate) fn bytes(&self) -> &[u8] {
        &self.bytes
    }
}

impl PartialEq for Image {
    fn eq(&self, other: &Self) -> bool {
        self.key == other.key
    }
}

impl Eq for Image {}

impl PartialOrd for Image {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Image {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.key.cmp(&other.key)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Capability {
    Kitty { animation: bool },
    None,
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Want {
    pub(crate) crop: Option<PixelRect>,
    pub(crate) cols: u16,
    pub(crate) rows: u16,
    pub(crate) cell_px: (u16, u16),
    pub(crate) background: [u8; 3],
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Request {
    Placeholder(ImageId),
    Fallback(Arc<Cells>),
    Pending,
    Failed(Refusal),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Kind {
    Kitty { animate: bool },
    Half { background: [u8; 3] },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct VariantKey {
    source: Key,
    crop: Option<PixelRect>,
    cols: u16,
    rows: u16,
    cell_px: (u16, u16),
    kind: Kind,
}

#[derive(Debug)]
enum SourceState {
    Queued(Arc<[u8]>),
    Decoding(u64),
    Ready(Arc<Decoded>),
    Failed(Refusal),
}

#[derive(Debug)]
struct Source {
    state: SourceState,
    used: u64,
}

impl Source {
    fn weight(&self) -> Option<u64> {
        match &self.state {
            SourceState::Ready(decoded) => Some(decoded.bytes()),
            SourceState::Failed(_) => Some(FAILED_WEIGHT),
            SourceState::Queued(_) | SourceState::Decoding(_) => None,
        }
    }
}

#[derive(Debug)]
enum VariantState {
    Rendering(u64),
    Kitty {
        id: ImageId,
        placement: PlacementId,
        rendered: Rendered,
        transmitted: bool,
    },
    Half(Arc<Cells>),
    Failed(Refusal),
}

#[derive(Debug)]
struct Variant {
    state: VariantState,
    used: u64,
}

impl Variant {
    fn weight(&self) -> Option<u64> {
        match &self.state {
            VariantState::Rendering(_) => None,
            VariantState::Kitty { rendered, .. } => Some(rendered.bytes()),
            VariantState::Half(cells) => Some(cells.iter().map(|row| row.len() as u64 * 6).sum()),
            VariantState::Failed(_) => Some(FAILED_WEIGHT),
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Target {
    Source(Key),
    Variant(VariantKey),
}

#[derive(Debug)]
enum Work {
    Decode {
        bytes: Arc<[u8]>,
        limits: Limits,
    },
    Render {
        decoded: Arc<Decoded>,
        crop: Option<PixelRect>,
        target: (u32, u32),
        animate: bool,
    },
    Half {
        decoded: Arc<Decoded>,
        crop: Option<PixelRect>,
        cols: u16,
        rows: u16,
        cell_px: (u16, u16),
        background: [u8; 3],
    },
}

#[derive(Debug)]
pub(crate) struct Job {
    ticket: u64,
    work: Work,
}

#[derive(Debug)]
enum Outcome {
    Decoded(Result<Decoded, Refusal>),
    Rendered(Result<Rendered, Refusal>),
    Half(Result<Cells, Refusal>),
}

#[derive(Debug)]
pub(crate) struct Done {
    ticket: u64,
    outcome: Outcome,
}

impl Job {
    pub(crate) fn run(self) -> Done {
        let outcome = match self.work {
            Work::Decode { bytes, limits } => Outcome::Decoded(decode::decode(&bytes, &limits)),
            Work::Render {
                decoded,
                crop,
                target,
                animate,
            } => Outcome::Rendered(decode::render(&decoded, crop, target, animate)),
            Work::Half {
                decoded,
                crop,
                cols,
                rows,
                cell_px,
                background,
            } => Outcome::Half(decode::halfblocks(
                &decoded, crop, cols, rows, cell_px, background,
            )),
        };
        Done {
            ticket: self.ticket,
            outcome,
        }
    }
}

#[derive(Debug)]
pub(crate) struct Store {
    capability: Capability,
    limits: Limits,
    budget: u64,
    now: u64,
    next_ticket: u64,
    ids: Ids,
    sources: BTreeMap<Key, Source>,
    variants: BTreeMap<VariantKey, Variant>,
    waiting: VecDeque<Key>,
    jobs: Vec<Job>,
    tickets: BTreeMap<u64, Target>,
}

impl Store {
    pub(crate) fn new(limits: Limits, budget: u64, first_id: u32) -> Self {
        Self {
            capability: Capability::Unknown,
            limits,
            budget,
            now: 0,
            next_ticket: 0,
            ids: Ids::new(first_id),
            sources: BTreeMap::new(),
            variants: BTreeMap::new(),
            waiting: VecDeque::new(),
            jobs: Vec::new(),
            tickets: BTreeMap::new(),
        }
    }

    pub(crate) fn set_capability(&mut self, capability: Capability) {
        self.capability = capability;
    }

    pub(crate) fn begin_frame(&mut self) {
        self.now += 1;
    }

    fn ticket(&mut self, target: Target) -> u64 {
        self.next_ticket += 1;
        self.tickets.insert(self.next_ticket, target);
        self.next_ticket
    }

    pub(crate) fn request(&mut self, image: &Image, want: Want) -> Request {
        let now = self.now;
        let kind = match self.capability {
            Capability::Kitty { animation } => Kind::Kitty { animate: animation },
            Capability::None | Capability::Unknown => Kind::Half {
                background: want.background,
            },
        };
        let key = VariantKey {
            source: image.key,
            crop: want.crop,
            cols: want.cols.max(1),
            rows: want.rows.max(1),
            cell_px: want.cell_px,
            kind,
        };
        if let Some(source) = self.sources.get_mut(&image.key) {
            source.used = now;
        }
        if let Some(variant) = self.variants.get_mut(&key) {
            variant.used = now;
            return match &variant.state {
                VariantState::Rendering(_) => Request::Pending,
                VariantState::Kitty { id, .. } => Request::Placeholder(*id),
                VariantState::Half(cells) => Request::Fallback(Arc::clone(cells)),
                VariantState::Failed(refusal) => Request::Failed(*refusal),
            };
        }
        let decoded = match self.sources.get(&image.key).map(|source| &source.state) {
            None => {
                self.sources.insert(
                    image.key,
                    Source {
                        state: SourceState::Queued(Arc::clone(&image.bytes)),
                        used: now,
                    },
                );
                self.waiting.push_back(image.key);
                return Request::Pending;
            }
            Some(SourceState::Queued(_) | SourceState::Decoding(_)) => return Request::Pending,
            Some(SourceState::Failed(refusal)) => return Request::Failed(*refusal),
            Some(SourceState::Ready(decoded)) => Arc::clone(decoded),
        };
        let Some(region) = decoded.region(want.crop) else {
            self.variants.insert(
                key,
                Variant {
                    state: VariantState::Failed(Refusal::DimensionsZero),
                    used: now,
                },
            );
            return Request::Failed(Refusal::DimensionsZero);
        };
        let work = match kind {
            Kind::Kitty { animate } => {
                let (cell_width, cell_height) = decode::cell_px(key.cell_px);
                Work::Render {
                    decoded,
                    crop: want.crop,
                    target: decode::fit(
                        (region.width, region.height),
                        (
                            u32::from(key.cols) * cell_width,
                            u32::from(key.rows) * cell_height,
                        ),
                        false,
                    ),
                    animate,
                }
            }
            Kind::Half { background } => Work::Half {
                decoded,
                crop: want.crop,
                cols: key.cols,
                rows: key.rows,
                cell_px: key.cell_px,
                background,
            },
        };
        let ticket = self.ticket(Target::Variant(key));
        self.jobs.push(Job { ticket, work });
        self.variants.insert(
            key,
            Variant {
                state: VariantState::Rendering(ticket),
                used: now,
            },
        );
        Request::Pending
    }

    pub(crate) fn take_jobs(&mut self) -> Vec<Job> {
        let mut jobs = std::mem::take(&mut self.jobs);
        let mut decoding = self
            .tickets
            .values()
            .filter(|target| matches!(target, Target::Source(_)))
            .count();
        while decoding < QUEUE {
            let Some(key) = self.waiting.pop_front() else {
                break;
            };
            let Some(source) = self.sources.get_mut(&key) else {
                continue;
            };
            let SourceState::Queued(bytes) = &source.state else {
                continue;
            };
            let bytes = Arc::clone(bytes);
            self.next_ticket += 1;
            let ticket = self.next_ticket;
            source.state = SourceState::Decoding(ticket);
            self.tickets.insert(ticket, Target::Source(key));
            jobs.push(Job {
                ticket,
                work: Work::Decode {
                    bytes,
                    limits: self.limits,
                },
            });
            decoding += 1;
        }
        jobs
    }

    pub(crate) fn complete(&mut self, done: Done) -> bool {
        let Some(target) = self.tickets.remove(&done.ticket) else {
            return false;
        };
        match (target, done.outcome) {
            (Target::Source(key), Outcome::Decoded(result)) => {
                let Some(source) = self.sources.get_mut(&key) else {
                    return false;
                };
                if !matches!(source.state, SourceState::Decoding(ticket) if ticket == done.ticket) {
                    return false;
                }
                source.state = match result {
                    Ok(decoded) => SourceState::Ready(Arc::new(decoded)),
                    Err(refusal) => SourceState::Failed(refusal),
                };
                true
            }
            (Target::Variant(key), outcome) => {
                let Some(variant) = self.variants.get_mut(&key) else {
                    return false;
                };
                if !matches!(variant.state, VariantState::Rendering(ticket) if ticket == done.ticket)
                {
                    return false;
                }
                variant.state = match outcome {
                    Outcome::Rendered(Ok(rendered)) => {
                        match (self.ids.image(), self.ids.placement()) {
                            (Some(id), Some(placement)) => VariantState::Kitty {
                                id,
                                placement,
                                rendered,
                                transmitted: false,
                            },
                            (id, placement) => {
                                if let Some(id) = id {
                                    self.ids.release_image(id);
                                }
                                if let Some(placement) = placement {
                                    self.ids.release_placement(placement);
                                }
                                VariantState::Failed(Refusal::Exhausted)
                            }
                        }
                    }
                    Outcome::Half(Ok(cells)) => VariantState::Half(Arc::new(cells)),
                    Outcome::Rendered(Err(refusal)) | Outcome::Half(Err(refusal)) => {
                        VariantState::Failed(refusal)
                    }
                    Outcome::Decoded(_) => return false,
                };
                true
            }
            (Target::Source(_), _) => false,
        }
    }

    pub(crate) fn end_frame(&mut self, out: &mut Vec<u8>, pass: Passthrough) -> bool {
        let start = out.len();
        let now = self.now;
        let idle: Vec<VariantKey> = self
            .variants
            .iter()
            .filter(|(_, variant)| now.saturating_sub(variant.used) > IDLE_FRAMES)
            .map(|(key, _)| *key)
            .collect();
        for key in idle {
            self.drop_variant(&key, out, pass);
        }
        if matches!(self.capability, Capability::Kitty { .. }) {
            for (key, variant) in &mut self.variants {
                if variant.used != now {
                    continue;
                }
                if let VariantState::Kitty {
                    id,
                    placement,
                    rendered,
                    transmitted: transmitted @ false,
                } = &mut variant.state
                {
                    transmit(out, pass, *id, *placement, rendered, key.cols, key.rows);
                    *transmitted = true;
                }
            }
        }
        self.evict(out, pass);
        out.len() > start
    }

    fn drop_variant(&mut self, key: &VariantKey, out: &mut Vec<u8>, pass: Passthrough) {
        let Some(variant) = self.variants.remove(key) else {
            return;
        };
        match variant.state {
            VariantState::Kitty {
                id,
                placement,
                transmitted,
                ..
            } => {
                if transmitted {
                    kitty::encode(&Command::DeleteImage { id }, pass, out);
                }
                self.ids.release_image(id);
                self.ids.release_placement(placement);
            }
            VariantState::Rendering(ticket) => {
                self.tickets.remove(&ticket);
            }
            VariantState::Half(_) | VariantState::Failed(_) => {}
        }
    }

    fn weight(&self) -> u64 {
        let sources: u64 = self.sources.values().filter_map(Source::weight).sum();
        let variants: u64 = self.variants.values().filter_map(Variant::weight).sum();
        sources + variants
    }

    fn evict(&mut self, out: &mut Vec<u8>, pass: Passthrough) {
        let now = self.now;
        while self.weight() > self.budget {
            let source = self
                .sources
                .iter()
                .filter(|(_, source)| source.used < now && source.weight().is_some())
                .min_by_key(|(_, source)| source.used)
                .map(|(key, source)| (source.used, *key));
            let variant = self
                .variants
                .iter()
                .filter(|(_, variant)| variant.used < now && variant.weight().is_some())
                .min_by_key(|(_, variant)| variant.used)
                .map(|(key, variant)| (variant.used, *key));
            match (source, variant) {
                (Some((source_used, key)), Some((variant_used, _)))
                    if source_used < variant_used =>
                {
                    self.sources.remove(&key);
                }
                (_, Some((_, key))) => self.drop_variant(&key, out, pass),
                (Some((_, key)), None) => {
                    self.sources.remove(&key);
                }
                (None, None) => break,
            }
        }
    }

    pub(crate) fn reset(&mut self) {
        for variant in self.variants.values_mut() {
            if let VariantState::Kitty { transmitted, .. } = &mut variant.state {
                *transmitted = false;
            }
        }
    }

    pub(crate) fn clear_owned(&mut self, out: &mut Vec<u8>, pass: Passthrough) -> bool {
        let start = out.len();
        for variant in std::mem::take(&mut self.variants).into_values() {
            if let VariantState::Kitty { id, placement, .. } = variant.state {
                kitty::encode(&Command::DeleteImage { id }, pass, out);
                self.ids.release_image(id);
                self.ids.release_placement(placement);
            }
        }
        self.sources.clear();
        self.waiting.clear();
        self.jobs.clear();
        self.tickets.clear();
        out.len() > start
    }
}

fn transmit(
    out: &mut Vec<u8>,
    pass: Passthrough,
    id: ImageId,
    placement: PlacementId,
    rendered: &Rendered,
    cols: u16,
    rows: u16,
) {
    let Some((first, rest)) = rendered.frames.split_first() else {
        return;
    };
    kitty::encode(
        &Command::Transmit {
            id,
            png: &first.data,
        },
        pass,
        out,
    );
    for frame in rest {
        kitty::encode(
            &Command::Frame {
                id,
                png: &frame.data,
                delay_ms: frame.delay_ms,
            },
            pass,
            out,
        );
    }
    kitty::encode(
        &Command::VirtualPlace {
            id,
            placement,
            cols,
            rows,
        },
        pass,
        out,
    );
    if !rest.is_empty() {
        kitty::encode(
            &Command::Gap {
                id,
                frame: 1,
                delay_ms: first.delay_ms,
            },
            pass,
            out,
        );
        kitty::encode(
            &Command::Animate {
                id,
                run: true,
                loops: INFINITE_LOOPS,
            },
            pass,
            out,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graphics::decode::CACHE_BYTES;
    use crate::graphics::decode::tests::{gif_bytes, png_bytes, solid};

    const KITTY: Capability = Capability::Kitty { animation: true };

    fn want(cols: u16, rows: u16) -> Want {
        Want {
            crop: None,
            cols,
            rows,
            cell_px: (10, 20),
            background: [0, 0, 0],
        }
    }

    fn image(color: [u8; 4]) -> Image {
        Image::new(Arc::from(png_bytes(&solid(8, 4, color))))
    }

    fn drain(store: &mut Store) -> usize {
        let jobs = store.take_jobs();
        let count = jobs.len();
        for job in jobs {
            store.complete(job.run());
        }
        count
    }

    fn ready(store: &mut Store, image: &Image, want: Want) -> Request {
        for _ in 0..3 {
            match store.request(image, want) {
                Request::Pending => {
                    drain(store);
                }
                other => return other,
            }
        }
        store.request(image, want)
    }

    fn text(out: &[u8]) -> String {
        String::from_utf8_lossy(out).into_owned()
    }

    fn placed(store: &mut Store, image: &Image, want: Want) -> ImageId {
        match ready(store, image, want) {
            Request::Placeholder(id) => id,
            other => panic!("expected placeholder, got {other:?}"),
        }
    }

    #[test]
    fn image_key_is_the_sha256_of_the_bytes() {
        let image = Image::new(Arc::from(&b"abc"[..]));
        assert_eq!(image.key()[..4], [0xba, 0x78, 0x16, 0xbf],);
    }

    #[test]
    fn ready_variant_transmits_and_places_once() {
        let mut store = Store::new(Limits::DEFAULT, CACHE_BYTES, 1);
        store.set_capability(KITTY);
        let image = image([255, 0, 0, 255]);
        store.begin_frame();
        assert_eq!(store.request(&image, want(4, 2)), Request::Pending);
        assert_eq!(drain(&mut store), 1);
        assert_eq!(store.request(&image, want(4, 2)), Request::Pending);
        let jobs = store.take_jobs();
        assert_eq!(jobs.len(), 1);
        for job in jobs {
            assert!(store.complete(job.run()));
        }
        let id = placed(&mut store, &image, want(4, 2));
        assert_eq!(id.get(), 1);
        let mut out = Vec::new();
        assert!(store.end_frame(&mut out, Passthrough::None));
        let emitted = text(&out);
        assert!(emitted.starts_with("\x1b_Ga=t,f=100,t=d,i=1,q=2;iVBOR"));
        assert!(emitted.ends_with("\x1b_Ga=p,U=1,i=1,p=1,c=4,r=2,C=1,q=2\x1b\\"));
        assert_eq!(emitted.matches("\x1b_G").count(), 2);

        store.begin_frame();
        assert_eq!(store.request(&image, want(4, 2)), Request::Placeholder(id));
        let mut again = Vec::new();
        assert!(!store.end_frame(&mut again, Passthrough::None));
        assert!(again.is_empty());
    }

    #[test]
    fn unused_variants_delete_only_their_own_ids() {
        let mut store = Store::new(Limits::DEFAULT, CACHE_BYTES, 40);
        store.set_capability(KITTY);
        let kept = image([255, 0, 0, 255]);
        let dropped = image([0, 255, 0, 255]);
        store.begin_frame();
        let kept_id = placed(&mut store, &kept, want(4, 2));
        let dropped_id = placed(&mut store, &dropped, want(4, 2));
        assert_ne!(kept_id, dropped_id);
        let mut out = Vec::new();
        store.end_frame(&mut out, Passthrough::None);
        let mut deletes = Vec::new();
        for _ in 0..=IDLE_FRAMES {
            store.begin_frame();
            store.request(&kept, want(4, 2));
            store.end_frame(&mut deletes, Passthrough::None);
        }
        assert_eq!(
            text(&deletes),
            format!("\x1b_Ga=d,d=I,i={},q=2\x1b\\", dropped_id.get())
        );
        store.begin_frame();
        assert_eq!(
            store.request(&kept, want(4, 2)),
            Request::Placeholder(kept_id)
        );
        let mut quiet = Vec::new();
        assert!(!store.end_frame(&mut quiet, Passthrough::None));
    }

    #[test]
    fn reset_retransmits_on_demand_without_deletes() {
        let mut store = Store::new(Limits::DEFAULT, CACHE_BYTES, 1);
        store.set_capability(KITTY);
        let image = image([0, 0, 255, 255]);
        store.begin_frame();
        let id = placed(&mut store, &image, want(3, 1));
        let mut out = Vec::new();
        store.end_frame(&mut out, Passthrough::None);
        store.reset();
        store.begin_frame();
        assert_eq!(store.request(&image, want(3, 1)), Request::Placeholder(id));
        let mut again = Vec::new();
        assert!(store.end_frame(&mut again, Passthrough::Tmux));
        let emitted = text(&again);
        assert!(emitted.starts_with("\x1bPtmux;\x1b\x1b_Ga=t,f=100,t=d,i=1,q=2;"));
        assert!(emitted.contains("a=p,U=1,i=1,p=1,c=3,r=1,C=1,q=2"));
        assert!(!emitted.contains("a=d"));
    }

    #[test]
    fn unknown_capability_falls_back_without_bytes() {
        let mut store = Store::new(Limits::DEFAULT, CACHE_BYTES, 1);
        let image = image([255, 0, 0, 255]);
        store.begin_frame();
        let Request::Fallback(cells) = ready(&mut store, &image, want(4, 2)) else {
            panic!("expected fallback");
        };
        assert_eq!(cells.len(), 2);
        assert!(cells.iter().all(|row| row.len() == 4));
        assert_eq!(cells[0][0], ([0, 0, 0], [255, 0, 0]));
        assert_eq!(cells[1][3], ([255, 0, 0], [0, 0, 0]));
        let mut out = Vec::new();
        assert!(!store.end_frame(&mut out, Passthrough::None));
        store.set_capability(Capability::None);
        store.begin_frame();
        assert!(matches!(
            store.request(&image, want(4, 2)),
            Request::Fallback(_)
        ));
        assert!(!store.end_frame(&mut out, Passthrough::None));
        assert!(out.is_empty());
    }

    #[test]
    fn refused_images_report_the_refusal_and_emit_nothing() {
        let mut store = Store::new(Limits::DEFAULT, CACHE_BYTES, 1);
        store.set_capability(KITTY);
        let image = Image::new(Arc::from(&b"\x89PNG\r\n\x1a\ntruncated"[..]));
        store.begin_frame();
        assert_eq!(
            ready(&mut store, &image, want(4, 2)),
            Request::Failed(Refusal::Corrupt)
        );
        let mut out = Vec::new();
        assert!(!store.end_frame(&mut out, Passthrough::None));
    }

    #[test]
    fn decode_queue_is_bounded() {
        let mut store = Store::new(Limits::DEFAULT, CACHE_BYTES, 1);
        store.begin_frame();
        let images: Vec<Image> = (0..QUEUE as u8 + 2)
            .map(|shade| image([shade, 0, 0, 255]))
            .collect();
        for image in &images {
            assert_eq!(store.request(image, want(2, 1)), Request::Pending);
        }
        let first = store.take_jobs();
        assert_eq!(first.len(), QUEUE);
        assert!(store.take_jobs().is_empty());
        for job in first {
            store.complete(job.run());
        }
        assert_eq!(store.take_jobs().len(), 2);
    }

    #[test]
    fn animated_gifs_transmit_frames_and_run() {
        let mut store = Store::new(Limits::DEFAULT, CACHE_BYTES, 5);
        store.set_capability(KITTY);
        let gif = Image::new(Arc::from(gif_bytes(
            4,
            2,
            &[([255, 0, 0, 255], 80), ([0, 0, 255, 255], 40)],
        )));
        store.begin_frame();
        let id = placed(&mut store, &gif, want(2, 1));
        let mut out = Vec::new();
        store.end_frame(&mut out, Passthrough::None);
        let emitted = text(&out);
        let order = [
            "a=t,f=100,t=d,i=5,q=2;",
            "a=f,i=5,f=100,z=40,q=2;",
            "a=p,U=1,i=5,p=1,c=2,r=1,C=1,q=2",
            "a=a,i=5,r=1,z=80,q=2",
            "a=a,i=5,s=3,v=1,q=2",
        ];
        let positions: Vec<usize> = order
            .iter()
            .map(|needle| emitted.find(needle).expect(needle))
            .collect();
        assert!(positions.windows(2).all(|pair| pair[0] < pair[1]));
        assert_eq!(id.get(), 5);

        let mut still = Store::new(Limits::DEFAULT, CACHE_BYTES, 5);
        still.set_capability(Capability::Kitty { animation: false });
        still.begin_frame();
        placed(&mut still, &gif, want(2, 1));
        let mut out = Vec::new();
        still.end_frame(&mut out, Passthrough::None);
        assert_eq!(text(&out).matches("\x1b_G").count(), 2);
    }

    #[test]
    fn eviction_under_budget_deletes_only_least_recent_entries() {
        let mut store = Store::new(Limits::DEFAULT, CACHE_BYTES, 1);
        store.set_capability(KITTY);
        let old = image([255, 0, 0, 255]);
        let new = image([0, 255, 0, 255]);
        store.begin_frame();
        let old_id = placed(&mut store, &old, want(4, 2));
        let mut out = Vec::new();
        store.end_frame(&mut out, Passthrough::None);
        store.budget = store.weight();

        store.begin_frame();
        let new_id = placed(&mut store, &new, want(4, 2));
        let mut evicted = Vec::new();
        store.end_frame(&mut evicted, Passthrough::None);
        let emitted = text(&evicted);
        assert!(emitted.contains(&format!("a=t,f=100,t=d,i={},q=2", new_id.get())));
        assert!(emitted.ends_with(&format!("\x1b_Ga=d,d=I,i={},q=2\x1b\\", old_id.get())));
        assert_eq!(emitted.matches("a=d").count(), 1);

        store.begin_frame();
        assert_eq!(store.request(&old, want(4, 2)), Request::Pending);
        assert_eq!(store.take_jobs().len(), 1);
    }

    #[test]
    fn clear_owned_deletes_allocated_ids_and_ignores_late_jobs() {
        let mut store = Store::new(Limits::DEFAULT, CACHE_BYTES, 1);
        store.set_capability(KITTY);
        let first = image([255, 0, 0, 255]);
        let second = image([0, 255, 0, 255]);
        store.begin_frame();
        let first_id = placed(&mut store, &first, want(4, 2));
        store.request(&second, want(4, 2));
        let late = store.take_jobs();
        let mut out = Vec::new();
        assert!(store.clear_owned(&mut out, Passthrough::None));
        assert_eq!(
            text(&out),
            format!("\x1b_Ga=d,d=I,i={},q=2\x1b\\", first_id.get())
        );
        for job in late {
            assert!(!store.complete(job.run()));
        }
        let mut quiet = Vec::new();
        assert!(!store.clear_owned(&mut quiet, Passthrough::None));
        assert!(!store.end_frame(&mut quiet, Passthrough::None));
    }

    #[test]
    fn crops_outside_the_image_fail() {
        let mut store = Store::new(Limits::DEFAULT, CACHE_BYTES, 1);
        store.set_capability(KITTY);
        let image = image([255, 0, 0, 255]);
        let outside = Want {
            crop: Some(PixelRect {
                x: 100,
                y: 0,
                width: 4,
                height: 4,
            }),
            ..want(2, 1)
        };
        store.begin_frame();
        assert_eq!(
            ready(&mut store, &image, outside),
            Request::Failed(Refusal::DimensionsZero)
        );
    }
}
