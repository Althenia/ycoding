use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use super::decode::{self, Cells, Decoded, Limits, MIB, PixelRect, Refusal, Rendered};
use super::kitty::{self, Command, Ids, ImageId, Passthrough, PlacementId};
use crate::clipboard::File;

pub(crate) type Key = [u8; 32];

const IDLE_FRAMES: u64 = 256;
const FAILED_WEIGHT: u64 = 1024;
const TERMINAL_OVERHEAD: u64 = 16 * 1024;
const CHUNK_OVERHEAD: u64 = 48;
const COMMAND_OVERHEAD: u64 = 256;
const INFINITE_LOOPS: u32 = 1;

/// Aggregate limits for every image resource the client holds.
///
/// `memory` covers decoded sources, rendered PNG frames waiting for upload
/// together with their base64 transmission bytes, half-block cells and the
/// reservations of queued decode and render jobs (encoded input plus expected
/// output). `terminal` is the estimated RGBA the terminal keeps for uploaded
/// Kitty images. `image` caps one rendered image (all animation frames), so a
/// render always fits beside a decoded source. `transmit` caps base64 bytes
/// written per frame; the first upload of a frame is always admitted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Budget {
    pub(crate) memory: u64,
    pub(crate) terminal: u64,
    pub(crate) image: u64,
    pub(crate) transmit: u64,
    pub(crate) jobs: usize,
}

impl Budget {
    pub(crate) const DEFAULT: Budget = Budget {
        memory: 128 * MIB,
        terminal: 256 * MIB,
        image: 16 * MIB,
        transmit: 8 * MIB,
        jobs: 4,
    };
}

pub(crate) fn digest(bytes: &[u8]) -> Key {
    let mut key = [0; 32];
    key.copy_from_slice(ring::digest::digest(&ring::digest::SHA256, bytes).as_ref());
    key
}

#[derive(Clone)]
enum Bytes {
    Shared(Arc<[u8]>),
    Attached(Arc<File>),
}

#[derive(Clone)]
pub(crate) struct Image {
    key: Key,
    bytes: Bytes,
}

impl std::fmt::Debug for Image {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Image")
            .field("length", &self.bytes().len())
            .finish_non_exhaustive()
    }
}

impl Image {
    pub(crate) fn new(bytes: Arc<[u8]>) -> Self {
        Self {
            key: digest(&bytes),
            bytes: Bytes::Shared(bytes),
        }
    }

    pub(crate) fn attached(file: Arc<File>, key: Key) -> Self {
        Self {
            key,
            bytes: Bytes::Attached(file),
        }
    }

    pub(crate) fn key(&self) -> Key {
        self.key
    }

    pub(crate) fn bytes(&self) -> &[u8] {
        match &self.bytes {
            Bytes::Shared(bytes) => bytes,
            Bytes::Attached(file) => &file.bytes,
        }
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
    Waiting,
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
    fn weight(&self) -> u64 {
        match &self.state {
            SourceState::Ready(decoded) => decoded.bytes(),
            SourceState::Failed(_) => FAILED_WEIGHT,
            SourceState::Waiting | SourceState::Decoding(_) => 0,
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Slot {
    id: ImageId,
    placement: PlacementId,
    uploaded: bool,
}

#[derive(Debug)]
enum Stage {
    Waiting,
    Rendering(u64),
    Png { rendered: Rendered, scheduled: bool },
    Shown { terminal: u64 },
    Half(Arc<Cells>),
    Failed(Refusal),
}

#[derive(Debug)]
struct Variant {
    stage: Stage,
    slot: Option<Slot>,
    used: u64,
}

impl Variant {
    fn weight(&self) -> u64 {
        match &self.stage {
            Stage::Png { rendered, .. } => rendered
                .frames
                .iter()
                .map(|frame| frame.data.len() as u64 + wire(frame.data.len() as u64))
                .sum(),
            Stage::Half(cells) => cells.iter().map(|row| row.len() as u64 * 6).sum(),
            Stage::Failed(_) => FAILED_WEIGHT,
            Stage::Waiting | Stage::Rendering(_) | Stage::Shown { .. } => 0,
        }
    }

    fn terminal(&self) -> u64 {
        match &self.stage {
            Stage::Shown { terminal } => *terminal,
            Stage::Png {
                rendered,
                scheduled: true,
            } => on_terminal(rendered),
            _ => 0,
        }
    }
}

fn wire(png: u64) -> u64 {
    png.div_ceil(3) * 4 + png.div_ceil(3072) * CHUNK_OVERHEAD + COMMAND_OVERHEAD
}

fn sent(rendered: &Rendered) -> u64 {
    rendered
        .frames
        .iter()
        .map(|frame| wire(frame.data.len() as u64))
        .sum()
}

fn on_terminal(rendered: &Rendered) -> u64 {
    u64::from(rendered.width) * u64::from(rendered.height) * 4 * rendered.frames.len() as u64
        + TERMINAL_OVERHEAD
}

fn shrink((width, height): (u32, u32), frames: u64, limit: u64) -> (u32, u32) {
    let bytes = u64::from(width) * u64::from(height) * 4 * frames;
    if bytes <= limit {
        return (width, height);
    }
    let scale = (limit as f64 / bytes as f64).sqrt();
    let side = |value: u32| ((f64::from(value) * scale) as u32).max(1);
    (side(width), side(height))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Target {
    Source(Key),
    Variant(VariantKey),
}

#[derive(Clone, Copy, Debug)]
struct Flight {
    target: Target,
    source: Key,
    reserved: u64,
}

#[derive(Debug)]
enum Work {
    Decode {
        image: Image,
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
    pub(crate) fn ticket(&self) -> u64 {
        self.ticket
    }

    pub(crate) fn run(self) -> Done {
        let outcome = match self.work {
            Work::Decode { image, limits } => {
                Outcome::Decoded(decode::decode(image.bytes(), &limits))
            }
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
    budget: Budget,
    now: u64,
    next_ticket: u64,
    ids: Ids,
    sources: BTreeMap<Key, Source>,
    variants: BTreeMap<VariantKey, Variant>,
    waiting: VecDeque<Key>,
    offers: BTreeMap<Key, Image>,
    flights: BTreeMap<u64, Flight>,
    deletes: Vec<Slot>,
    frame_terminal: u64,
    frame_transmit: u64,
    deferred: bool,
    blocked: bool,
    scope: &'static AtomicU64,
    seen_scope: u64,
    retire_before: u64,
}

impl Store {
    pub(crate) fn new(
        limits: Limits,
        budget: Budget,
        first_id: u32,
        scope: &'static AtomicU64,
    ) -> Self {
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
            offers: BTreeMap::new(),
            flights: BTreeMap::new(),
            deletes: Vec::new(),
            frame_terminal: 0,
            frame_transmit: 0,
            deferred: false,
            blocked: false,
            scope,
            seen_scope: scope.load(Ordering::Relaxed),
            retire_before: 0,
        }
    }

    pub(crate) fn set_capability(&mut self, capability: Capability) {
        self.capability = capability;
    }

    pub(crate) fn supports_kitty(&self) -> bool {
        matches!(self.capability, Capability::Kitty { .. })
    }

    pub(crate) fn begin_frame(&mut self) {
        self.now += 1;
        self.frame_terminal = 0;
        self.frame_transmit = 0;
        let scope = self.scope.load(Ordering::Relaxed);
        if scope != self.seen_scope {
            self.seen_scope = scope;
            self.retire_before = self.now + 1;
        }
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
        if let Some(variant) = self.variants.get_mut(&key) {
            let first = variant.used != now;
            variant.used = now;
            let placeholder = variant
                .slot
                .map_or(Request::Pending, |slot| Request::Placeholder(slot.id));
            match &variant.stage {
                Stage::Shown { terminal } => {
                    if first {
                        self.frame_terminal += terminal;
                    }
                    return placeholder;
                }
                Stage::Png {
                    scheduled: true, ..
                } => return placeholder,
                Stage::Png { .. } => return self.schedule(key),
                Stage::Half(cells) => return Request::Fallback(Arc::clone(cells)),
                Stage::Failed(refusal) => return Request::Failed(*refusal),
                Stage::Rendering(_) => return Request::Pending,
                Stage::Waiting => {}
            }
        }
        let waiting = &mut self.waiting;
        let source = self.sources.entry(image.key).or_insert_with(|| {
            waiting.push_back(image.key);
            Source {
                state: SourceState::Waiting,
                used: now,
            }
        });
        source.used = now;
        match &source.state {
            SourceState::Failed(refusal) => return Request::Failed(*refusal),
            SourceState::Ready(decoded) if decoded.region(want.crop).is_none() => {
                self.variants.insert(
                    key,
                    Variant {
                        stage: Stage::Failed(Refusal::DimensionsZero),
                        slot: None,
                        used: now,
                    },
                );
                return Request::Failed(Refusal::DimensionsZero);
            }
            SourceState::Waiting => {
                self.offers.insert(image.key, image.clone());
            }
            SourceState::Ready(_) | SourceState::Decoding(_) => {}
        }
        self.variants.entry(key).or_insert(Variant {
            stage: Stage::Waiting,
            slot: None,
            used: now,
        });
        Request::Pending
    }

    fn schedule(&mut self, key: VariantKey) -> Request {
        let Some(variant) = self.variants.get_mut(&key) else {
            return Request::Pending;
        };
        let Some(slot) = variant.slot else {
            return Request::Pending;
        };
        let Stage::Png {
            rendered,
            scheduled,
        } = &mut variant.stage
        else {
            return Request::Pending;
        };
        let terminal = on_terminal(rendered);
        let bytes = sent(rendered);
        if self.frame_terminal + terminal > self.budget.terminal {
            return Request::Failed(Refusal::Exhausted);
        }
        if self.frame_transmit > 0 && self.frame_transmit + bytes > self.budget.transmit {
            self.deferred = true;
            return Request::Pending;
        }
        *scheduled = true;
        self.frame_terminal += terminal;
        self.frame_transmit += bytes;
        Request::Placeholder(slot.id)
    }

    fn launch(&mut self, target: Target, source: Key, reserved: u64) -> u64 {
        self.next_ticket += 1;
        self.flights.insert(
            self.next_ticket,
            Flight {
                target,
                source,
                reserved,
            },
        );
        self.next_ticket
    }

    fn fail(&mut self, key: VariantKey, refusal: Refusal) {
        if let Some(variant) = self.variants.get_mut(&key) {
            variant.stage = Stage::Failed(refusal);
        }
    }

    fn plan(&self, key: VariantKey, decoded: Arc<Decoded>, region: PixelRect) -> (Work, u64) {
        match key.kind {
            Kind::Kitty { animate } => {
                let (cell_width, cell_height) = decode::cell_px(key.cell_px);
                let frames = if animate {
                    decoded.frames.len() as u64
                } else {
                    1
                };
                let target = shrink(
                    decode::fit(
                        (region.width, region.height),
                        (
                            u32::from(key.cols) * cell_width,
                            u32::from(key.rows) * cell_height,
                        ),
                        false,
                    ),
                    frames,
                    self.budget.image,
                );
                let rgba = u64::from(target.0) * u64::from(target.1) * 4;
                let png = rgba + rgba / 64 + 4096;
                (
                    Work::Render {
                        decoded,
                        crop: key.crop,
                        target,
                        animate,
                    },
                    frames * (png + wire(png)) + rgba,
                )
            }
            Kind::Half { background } => (
                Work::Half {
                    decoded,
                    crop: key.crop,
                    cols: key.cols,
                    rows: key.rows,
                    cell_px: key.cell_px,
                    background,
                },
                u64::from(key.cols) * u64::from(key.rows) * 14 + 1024,
            ),
        }
    }

    pub(crate) fn take_jobs(&mut self) -> Vec<Job> {
        let mut jobs = Vec::new();
        let renders: Vec<VariantKey> = self
            .variants
            .iter()
            .filter(|(_, variant)| matches!(variant.stage, Stage::Waiting))
            .map(|(key, _)| *key)
            .collect();
        for key in renders {
            if self.flights.len() >= self.budget.jobs {
                break;
            }
            let decoded = match self.sources.get(&key.source).map(|source| &source.state) {
                Some(SourceState::Ready(decoded)) => Arc::clone(decoded),
                Some(SourceState::Failed(refusal)) => {
                    let refusal = *refusal;
                    self.fail(key, refusal);
                    continue;
                }
                _ => continue,
            };
            let Some(region) = decoded.region(key.crop) else {
                self.fail(key, Refusal::DimensionsZero);
                continue;
            };
            let (work, reserved) = self.plan(key, decoded, region);
            if reserved > self.budget.memory {
                self.fail(key, Refusal::Exhausted);
                continue;
            }
            if !self.make_room(reserved, Some(key.source)) {
                self.blocked = true;
                break;
            }
            let ticket = self.launch(Target::Variant(key), key.source, reserved);
            if let Some(variant) = self.variants.get_mut(&key) {
                variant.stage = Stage::Rendering(ticket);
            }
            jobs.push(Job { ticket, work });
        }
        while self.flights.len() < self.budget.jobs {
            let Some(key) = self.waiting.pop_front() else {
                break;
            };
            if !matches!(
                self.sources.get(&key).map(|source| &source.state),
                Some(SourceState::Waiting)
            ) {
                continue;
            }
            let Some(image) = self.offers.get(&key).cloned() else {
                self.sources.remove(&key);
                continue;
            };
            let reserved = match decode::footprint(image.bytes(), &self.limits) {
                Ok(reserved) if reserved <= self.budget.memory => Ok(reserved),
                Ok(_) => Err(Refusal::DecodedTooLarge {
                    limit: self.budget.memory,
                }),
                Err(refusal) => Err(refusal),
            };
            let reserved = match reserved {
                Ok(reserved) => reserved,
                Err(refusal) => {
                    if let Some(source) = self.sources.get_mut(&key) {
                        source.state = SourceState::Failed(refusal);
                    }
                    continue;
                }
            };
            if !self.make_room(reserved, None) {
                self.waiting.push_front(key);
                self.blocked = true;
                break;
            }
            let ticket = self.launch(Target::Source(key), key, reserved);
            if let Some(source) = self.sources.get_mut(&key) {
                source.state = SourceState::Decoding(ticket);
            }
            jobs.push(Job {
                ticket,
                work: Work::Decode {
                    image,
                    limits: self.limits,
                },
            });
        }
        jobs
    }

    fn live(&self, ticket: u64) -> bool {
        match self.flights.get(&ticket).map(|flight| flight.target) {
            Some(Target::Source(key)) => matches!(
                self.sources.get(&key).map(|source| &source.state),
                Some(SourceState::Decoding(current)) if *current == ticket
            ),
            Some(Target::Variant(key)) => matches!(
                self.variants.get(&key).map(|variant| &variant.stage),
                Some(Stage::Rendering(current)) if *current == ticket
            ),
            None => false,
        }
    }

    pub(crate) fn start(&mut self, ticket: u64) -> bool {
        let live = self.live(ticket);
        if !live {
            self.flights.remove(&ticket);
        }
        live
    }

    pub(crate) fn abandon(&mut self, ticket: u64) {
        let live = self.live(ticket);
        let Some(flight) = self.flights.remove(&ticket) else {
            return;
        };
        if !live {
            return;
        }
        match flight.target {
            Target::Source(key) => {
                if let Some(source) = self.sources.get_mut(&key) {
                    source.state = SourceState::Waiting;
                    self.waiting.push_front(key);
                }
            }
            Target::Variant(key) => {
                if let Some(variant) = self.variants.get_mut(&key) {
                    variant.stage = Stage::Waiting;
                }
            }
        }
    }

    pub(crate) fn complete(&mut self, done: Done) -> bool {
        let live = self.live(done.ticket);
        if self.flights.remove(&done.ticket).is_none() {
            return false;
        }
        let applied = live && self.apply(done);
        self.make_room(0, None);
        applied
    }

    fn apply(&mut self, done: Done) -> bool {
        match done.outcome {
            Outcome::Decoded(result) => {
                let Some(source) = self
                    .sources
                    .values_mut()
                    .find(|source| matches!(source.state, SourceState::Decoding(ticket) if ticket == done.ticket))
                else {
                    return false;
                };
                source.state = match result {
                    Ok(decoded) => SourceState::Ready(Arc::new(decoded)),
                    Err(refusal) => SourceState::Failed(refusal),
                };
                true
            }
            outcome => {
                let Some(key) = self
                    .variants
                    .iter()
                    .find(|(_, variant)| matches!(variant.stage, Stage::Rendering(ticket) if ticket == done.ticket))
                    .map(|(key, _)| *key)
                else {
                    return false;
                };
                let stage = match outcome {
                    Outcome::Rendered(Ok(rendered)) => match self.slot(key) {
                        Some(_) => Stage::Png {
                            rendered,
                            scheduled: false,
                        },
                        None => Stage::Failed(Refusal::Exhausted),
                    },
                    Outcome::Half(Ok(cells)) => Stage::Half(Arc::new(cells)),
                    Outcome::Rendered(Err(refusal)) | Outcome::Half(Err(refusal)) => {
                        Stage::Failed(refusal)
                    }
                    Outcome::Decoded(_) => return false,
                };
                if let Some(variant) = self.variants.get_mut(&key) {
                    variant.stage = stage;
                }
                true
            }
        }
    }

    fn slot(&mut self, key: VariantKey) -> Option<Slot> {
        let variant = self.variants.get_mut(&key)?;
        if variant.slot.is_none() {
            let (Some(id), Some(placement)) = (self.ids.image(), self.ids.placement()) else {
                return None;
            };
            variant.slot = Some(Slot {
                id,
                placement,
                uploaded: false,
            });
        }
        variant.slot
    }

    fn memory(&self) -> u64 {
        let sources: u64 = self.sources.values().map(Source::weight).sum();
        let variants: u64 = self.variants.values().map(Variant::weight).sum();
        let flights: u64 = self.flights.values().map(|flight| flight.reserved).sum();
        sources + variants + flights
    }

    fn make_room(&mut self, need: u64, protect: Option<Key>) -> bool {
        let mut used = self.memory();
        while used.saturating_add(need) > self.budget.memory {
            let Some(victim) = self.victim(protect) else {
                return false;
            };
            let freed = match victim {
                Target::Source(key) => self
                    .sources
                    .remove(&key)
                    .map_or(0, |source| source.weight()),
                Target::Variant(key) => {
                    let weight = self.variants.get(&key).map_or(0, Variant::weight);
                    self.drop_variant(&key);
                    weight
                }
            };
            used = used.saturating_sub(freed);
        }
        true
    }

    fn victim(&self, protect: Option<Key>) -> Option<Target> {
        let now = self.now;
        let pinned = |key: &Key| {
            Some(*key) == protect
                || self.flights.values().any(|flight| {
                    matches!(flight.target, Target::Variant(_)) && flight.source == *key
                })
        };
        let needed = |key: &Key| {
            self.variants.iter().any(|(variant_key, variant)| {
                variant_key.source == *key && matches!(variant.stage, Stage::Waiting)
            })
        };
        let evictable = |(key, source): &(&Key, &Source)| source.weight() > 0 && !pinned(key);
        self.sources
            .iter()
            .filter(|entry| entry.1.used < now && evictable(entry))
            .map(|(key, source)| (source.used, Target::Source(*key)))
            .chain(
                self.variants
                    .iter()
                    .filter(|(_, variant)| variant.used < now && variant.weight() > 0)
                    .map(|(key, variant)| (variant.used, Target::Variant(*key))),
            )
            .min_by_key(|(used, _)| *used)
            .map(|(_, target)| target)
            .or_else(|| {
                self.sources
                    .iter()
                    .filter(evictable)
                    .min_by_key(|(key, source)| (needed(key), source.used))
                    .map(|(key, _)| Target::Source(*key))
            })
    }

    fn drop_variant(&mut self, key: &VariantKey) {
        let Some(variant) = self.variants.remove(key) else {
            return;
        };
        let Some(slot) = variant.slot else {
            return;
        };
        let scheduled = matches!(
            variant.stage,
            Stage::Png {
                scheduled: true,
                ..
            }
        );
        if slot.uploaded || scheduled {
            self.deletes.push(slot);
        } else {
            self.ids.release_image(slot.id);
            self.ids.release_placement(slot.placement);
        }
    }

    fn fit_terminal(&mut self) {
        let now = self.now;
        let mut used: u64 = self.variants.values().map(Variant::terminal).sum();
        while used > self.budget.terminal {
            let victim = self
                .variants
                .iter()
                .filter(|(_, variant)| {
                    variant.used < now && matches!(variant.stage, Stage::Shown { .. })
                })
                .min_by_key(|(_, variant)| variant.used)
                .map(|(key, variant)| (*key, variant.terminal()));
            if let Some((key, terminal)) = victim {
                self.drop_variant(&key);
                used -= terminal;
                continue;
            }
            let Some(variant) = self.variants.values_mut().rev().find(|variant| {
                matches!(
                    variant.stage,
                    Stage::Png {
                        scheduled: true,
                        ..
                    }
                )
            }) else {
                break;
            };
            used -= variant.terminal();
            if let Stage::Png { scheduled, .. } = &mut variant.stage {
                *scheduled = false;
            }
            self.deferred = true;
        }
    }

    pub(crate) fn end_frame(&mut self, out: &mut Vec<u8>, pass: Passthrough) -> bool {
        let start = out.len();
        let now = self.now;
        let retire = self.retire_before;
        let stale = |used: u64| used < now && (now - used > IDLE_FRAMES || used < retire);
        let shown: BTreeSet<Key> = self
            .variants
            .iter()
            .filter(|(_, variant)| variant.used == now)
            .map(|(key, _)| key.source)
            .collect();
        let obsolete: Vec<VariantKey> = self
            .variants
            .iter()
            .filter(|(key, variant)| {
                variant.used < now
                    && (stale(variant.used)
                        || shown.contains(&key.source)
                        || matches!(
                            variant.stage,
                            Stage::Waiting | Stage::Failed(Refusal::Exhausted)
                        ))
            })
            .map(|(key, _)| *key)
            .collect();
        for key in obsolete {
            self.drop_variant(&key);
        }
        self.sources.retain(|_, source| {
            source.used == now
                || !(stale(source.used) || matches!(source.state, SourceState::Waiting))
        });
        let sources = &self.sources;
        self.waiting.retain(|key| sources.contains_key(key));
        self.offers.clear();
        let ready: Vec<VariantKey> = self
            .variants
            .iter()
            .filter(|(_, variant)| {
                variant.used == now
                    && matches!(
                        variant.stage,
                        Stage::Png {
                            scheduled: false,
                            ..
                        }
                    )
            })
            .map(|(key, _)| *key)
            .collect();
        for key in ready {
            self.schedule(key);
        }
        self.fit_terminal();
        let freed = !self.deletes.is_empty();
        for slot in std::mem::take(&mut self.deletes) {
            kitty::encode(&Command::DeleteImage { id: slot.id }, pass, out);
            self.ids.release_image(slot.id);
            self.ids.release_placement(slot.placement);
        }
        let mut uploaded = false;
        for (key, variant) in &mut self.variants {
            let (
                Some(slot),
                Stage::Png {
                    rendered,
                    scheduled: true,
                },
            ) = (&mut variant.slot, &variant.stage)
            else {
                continue;
            };
            transmit(
                out,
                pass,
                slot.id,
                slot.placement,
                rendered,
                key.cols,
                key.rows,
            );
            slot.uploaded = true;
            let terminal = on_terminal(rendered);
            variant.stage = Stage::Shown { terminal };
            uploaded = true;
        }
        self.make_room(0, None);
        if self.blocked && (uploaded || freed) {
            self.deferred = true;
        }
        self.blocked = false;
        out.len() > start
    }

    pub(crate) fn take_deferred(&mut self) -> bool {
        std::mem::take(&mut self.deferred)
    }

    pub(crate) fn reset(&mut self) {
        for variant in self.variants.values_mut() {
            if matches!(variant.stage, Stage::Shown { .. }) {
                variant.stage = Stage::Waiting;
            } else if let Stage::Png { scheduled, .. } = &mut variant.stage {
                *scheduled = false;
            }
        }
    }

    pub(crate) fn clear_owned(&mut self, out: &mut Vec<u8>, pass: Passthrough) -> bool {
        let start = out.len();
        let slots: Vec<Slot> = std::mem::take(&mut self.deletes)
            .into_iter()
            .chain(
                std::mem::take(&mut self.variants)
                    .into_values()
                    .filter_map(|variant| variant.slot),
            )
            .collect();
        for slot in slots {
            kitty::encode(&Command::DeleteImage { id: slot.id }, pass, out);
            self.ids.release_image(slot.id);
            self.ids.release_placement(slot.placement);
        }
        self.sources.clear();
        self.waiting.clear();
        self.offers.clear();
        out.len() > start
    }

    #[cfg(test)]
    fn usage(&self) -> Usage {
        Usage {
            memory: self.memory(),
            terminal: self.variants.values().map(Variant::terminal).sum(),
            ids: self.ids.live().0,
            jobs: self.flights.len(),
        }
    }
}

#[cfg(test)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Usage {
    memory: u64,
    terminal: u64,
    ids: usize,
    jobs: usize,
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
    use crate::graphics::decode::tests::{gif_bytes, png_bytes, solid};
    use std::collections::BTreeMap;

    const KITTY: Capability = Capability::Kitty { animation: true };

    fn scope() -> &'static AtomicU64 {
        Box::leak(Box::new(AtomicU64::new(0)))
    }

    fn fresh(budget: Budget, first_id: u32) -> Store {
        Store::new(Limits::DEFAULT, budget, first_id, scope())
    }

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

    fn noise(width: u32, height: u32, seed: u32) -> ::image::RgbaImage {
        let mut state = seed.wrapping_mul(2_654_435_761).wrapping_add(1);
        ::image::RgbaImage::from_fn(width, height, |_, _| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            let [r, g, b, _] = state.to_le_bytes();
            ::image::Rgba([r, g, b, 255])
        })
    }

    fn noisy(count: u32, side: u32) -> Vec<Image> {
        (0..count)
            .map(|seed| Image::new(Arc::from(png_bytes(&noise(side, side, seed)))))
            .collect()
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

    #[derive(Default)]
    struct Terminal {
        live: BTreeMap<u32, u32>,
        uploads: BTreeMap<u32, usize>,
        transmitted: usize,
        deleted: usize,
    }

    impl Terminal {
        fn apply(&mut self, out: &[u8]) {
            for command in text(out).split("\x1b_G").skip(1) {
                let control = command.split([';', '\x1b']).next().unwrap_or_default();
                let field = |name: &str| {
                    control
                        .split(',')
                        .find_map(|pair| pair.strip_prefix(name))
                        .and_then(|value| value.parse::<u32>().ok())
                };
                if control.starts_with("a=t,") {
                    let id = field("i=").expect("id");
                    *self.live.entry(id).or_default() += 1;
                    *self.uploads.entry(id).or_default() += 1;
                    self.transmitted += 1;
                } else if control.starts_with("a=d,d=I,") {
                    let id = field("i=").expect("id");
                    self.live.remove(&id);
                    self.deleted += 1;
                }
            }
        }
    }

    struct Peak {
        memory: u64,
        terminal: u64,
        ids: usize,
        jobs: usize,
    }

    impl Peak {
        fn new() -> Self {
            Self {
                memory: 0,
                terminal: 0,
                ids: 0,
                jobs: 0,
            }
        }

        fn see(&mut self, store: &Store) {
            let usage = store.usage();
            self.memory = self.memory.max(usage.memory);
            self.ids = self.ids.max(usage.ids);
            self.jobs = self.jobs.max(usage.jobs);
        }

        fn flushed(&mut self, store: &Store) {
            self.see(store);
            self.terminal = self.terminal.max(store.usage().terminal);
        }
    }

    fn frame(
        store: &mut Store,
        terminal: &mut Terminal,
        peak: &mut Peak,
        shown: &[(&Image, Want)],
    ) -> Vec<Request> {
        store.begin_frame();
        let requests = shown
            .iter()
            .map(|(image, want)| store.request(image, *want))
            .collect();
        let jobs = store.take_jobs();
        peak.see(store);
        for job in jobs {
            if store.start(job.ticket()) {
                store.complete(job.run());
            }
            peak.see(store);
        }
        let mut out = Vec::new();
        store.end_frame(&mut out, Passthrough::None);
        peak.flushed(store);
        terminal.apply(&out);
        requests
    }

    fn settle(
        store: &mut Store,
        terminal: &mut Terminal,
        peak: &mut Peak,
        shown: &[(&Image, Want)],
    ) -> Vec<Request> {
        let mut requests = Vec::new();
        for _ in 0..64 {
            requests = frame(store, terminal, peak, shown);
            if requests.iter().all(|request| request != &Request::Pending) {
                break;
            }
        }
        requests
    }

    fn uploaded(store: &Store) -> BTreeSet<u32> {
        store
            .variants
            .values()
            .filter_map(|variant| variant.slot.filter(|slot| slot.uploaded))
            .map(|slot| slot.id.get())
            .collect()
    }

    #[test]
    fn generated_image_debug_does_not_include_bytes_or_attachment_names() {
        let bytes = b"private-pixels";
        let file = File {
            name: "private-name.png".into(),
            mime: "image/png",
            bytes: bytes.to_vec(),
        };
        for image in [
            Image::new(Arc::from(bytes.as_slice())),
            Image::attached(Arc::new(file), digest(bytes)),
        ] {
            let text = format!("{image:?}");
            assert!(!text.contains("private-"));
            assert!(!text.contains(&format!("{:?}", image.bytes())));
            assert!(!text.contains(&format!("{:?}", image.key())));
        }
    }

    #[test]
    fn image_key_is_the_sha256_of_the_bytes_and_attachments_share_bytes() {
        let image = Image::new(Arc::from(&b"abc"[..]));
        assert_eq!(image.key()[..4], [0xba, 0x78, 0x16, 0xbf]);
        let file = Arc::new(File {
            name: "a.png".into(),
            mime: "image/png",
            bytes: b"abc".to_vec(),
        });
        let attached = Image::attached(Arc::clone(&file), digest(&file.bytes));
        assert_eq!(attached, image);
        assert_eq!(attached.bytes().as_ptr(), file.bytes.as_ptr());
        assert_eq!(file.bytes, b"abc");
    }

    #[test]
    fn ready_variant_transmits_and_places_once() {
        let mut store = fresh(Budget::DEFAULT, 1);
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
        assert_eq!(
            store.usage().memory,
            store.sources.values().map(Source::weight).sum::<u64>()
        );
    }

    #[test]
    fn unused_variants_delete_only_their_own_ids() {
        let mut store = fresh(Budget::DEFAULT, 40);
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
    fn reset_rerenders_and_retransmits_the_same_id_without_deletes() {
        let mut store = fresh(Budget::DEFAULT, 1);
        store.set_capability(KITTY);
        let image = image([0, 0, 255, 255]);
        store.begin_frame();
        let id = placed(&mut store, &image, want(3, 1));
        let mut out = Vec::new();
        store.end_frame(&mut out, Passthrough::None);
        store.reset();
        store.begin_frame();
        assert_eq!(placed(&mut store, &image, want(3, 1)), id);
        let mut again = Vec::new();
        assert!(store.end_frame(&mut again, Passthrough::Tmux));
        let emitted = text(&again);
        assert!(emitted.starts_with("\x1bPtmux;\x1b\x1b_Ga=t,f=100,t=d,i=1,q=2;"));
        assert!(emitted.contains("a=p,U=1,i=1,p=1,c=3,r=1,C=1,q=2"));
        assert!(!emitted.contains("a=d"));
        assert_eq!(store.usage().ids, 1);
    }

    #[test]
    fn unknown_capability_falls_back_without_bytes() {
        let mut store = fresh(Budget::DEFAULT, 1);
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
        let mut store = fresh(Budget::DEFAULT, 1);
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
    fn in_flight_jobs_are_bounded_and_every_image_still_loads() {
        let mut store = fresh(Budget::DEFAULT, 1);
        store.set_capability(KITTY);
        let images: Vec<Image> = (0..10u8).map(|shade| image([shade, 0, 0, 255])).collect();
        let shown: Vec<(&Image, Want)> = images.iter().map(|image| (image, want(2, 1))).collect();
        let mut terminal = Terminal::default();
        let mut peak = Peak::new();
        let first = frame(&mut store, &mut terminal, &mut peak, &shown);
        assert!(first.iter().all(|request| request == &Request::Pending));
        store.begin_frame();
        for (image, want) in &shown {
            store.request(image, *want);
        }
        let jobs = store.take_jobs();
        assert_eq!(jobs.len(), Budget::DEFAULT.jobs);
        assert!(store.take_jobs().is_empty());
        for job in jobs {
            store.complete(job.run());
        }
        let mut out = Vec::new();
        store.end_frame(&mut out, Passthrough::None);
        let requests = settle(&mut store, &mut terminal, &mut peak, &shown);
        assert!(
            requests
                .iter()
                .all(|request| matches!(request, Request::Placeholder(_)))
        );
        assert!(peak.jobs <= Budget::DEFAULT.jobs);
        assert!(terminal.uploads.values().all(|count| *count == 1));
    }

    #[test]
    fn animated_gifs_transmit_frames_and_run() {
        let mut store = fresh(Budget::DEFAULT, 5);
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

        let mut still = fresh(Budget::DEFAULT, 5);
        still.set_capability(Capability::Kitty { animation: false });
        still.begin_frame();
        placed(&mut still, &gif, want(2, 1));
        let mut out = Vec::new();
        still.end_frame(&mut out, Passthrough::None);
        assert_eq!(text(&out).matches("\x1b_G").count(), 2);
    }

    #[test]
    fn terminal_eviction_deletes_only_least_recent_images_before_uploading() {
        let mut store = fresh(Budget::DEFAULT, 1);
        store.set_capability(KITTY);
        let old = image([255, 0, 0, 255]);
        let new = image([0, 255, 0, 255]);
        store.begin_frame();
        let old_id = placed(&mut store, &old, want(4, 2));
        let mut out = Vec::new();
        store.end_frame(&mut out, Passthrough::None);
        store.budget.terminal = store.usage().terminal;

        store.begin_frame();
        let new_id = placed(&mut store, &new, want(4, 2));
        let mut evicted = Vec::new();
        store.end_frame(&mut evicted, Passthrough::None);
        let emitted = text(&evicted);
        let delete = format!("\x1b_Ga=d,d=I,i={},q=2\x1b\\", old_id.get());
        assert!(emitted.starts_with(&delete), "{emitted:?}");
        assert!(emitted.contains(&format!("a=t,f=100,t=d,i={},q=2", new_id.get())));
        assert_eq!(emitted.matches("a=d").count(), 1);
        assert!(store.usage().terminal <= store.budget.terminal);

        store.begin_frame();
        assert_eq!(store.request(&old, want(4, 2)), Request::Pending);
        assert_eq!(store.take_jobs().len(), 1);
    }

    #[test]
    fn clear_owned_deletes_allocated_ids_and_ignores_late_jobs() {
        let mut store = fresh(Budget::DEFAULT, 1);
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
        assert_eq!(store.usage(), Usage::default());
        let mut quiet = Vec::new();
        assert!(!store.clear_owned(&mut quiet, Passthrough::None));
        assert!(!store.end_frame(&mut quiet, Passthrough::None));
    }

    #[test]
    fn crops_outside_the_image_fail() {
        let mut store = fresh(Budget::DEFAULT, 1);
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

    #[test]
    fn aggregate_memory_cap_holds_with_every_image_on_screen() {
        let budget = Budget {
            memory: 4 * MIB,
            ..Budget::DEFAULT
        };
        let mut store = fresh(budget, 1);
        store.set_capability(KITTY);
        let images = noisy(24, 256);
        let shown: Vec<(&Image, Want)> = images.iter().map(|image| (image, want(20, 10))).collect();
        let mut terminal = Terminal::default();
        let mut peak = Peak::new();
        let requests = settle(&mut store, &mut terminal, &mut peak, &shown);
        assert!(
            requests
                .iter()
                .all(|request| matches!(request, Request::Placeholder(_))),
            "{requests:?}"
        );
        assert!(peak.memory <= budget.memory, "peak {}", peak.memory);
        assert!(peak.jobs <= budget.jobs);
        assert_eq!(terminal.live.len(), 24);
        assert!(terminal.uploads.values().all(|count| *count == 1));
        for _ in 0..8 {
            frame(&mut store, &mut terminal, &mut peak, &shown);
        }
        assert_eq!(terminal.transmitted, 24);
        assert!(peak.memory <= budget.memory, "peak {}", peak.memory);
        let mut out = Vec::new();
        store.clear_owned(&mut out, Passthrough::None);
        terminal.apply(&out);
        assert!(terminal.live.is_empty(), "orphans {:?}", terminal.live);
        assert_eq!(store.usage().ids, 0);
    }

    #[test]
    fn terminal_budget_shows_a_chip_instead_of_overflowing_and_recovers_on_scroll() {
        let mut probe = fresh(Budget::DEFAULT, 1);
        probe.set_capability(KITTY);
        let images = noisy(6, 64);
        probe.begin_frame();
        placed(&mut probe, &images[0], want(8, 4));
        let one = probe
            .variants
            .values()
            .map(|variant| match &variant.stage {
                Stage::Png { rendered, .. } => on_terminal(rendered),
                _ => 0,
            })
            .sum::<u64>();
        let budget = Budget {
            terminal: one * 3,
            ..Budget::DEFAULT
        };
        let mut store = fresh(budget, 1);
        store.set_capability(KITTY);
        let shown: Vec<(&Image, Want)> = images.iter().map(|image| (image, want(8, 4))).collect();
        let mut terminal = Terminal::default();
        let mut peak = Peak::new();
        let requests = settle(&mut store, &mut terminal, &mut peak, &shown);
        assert_eq!(
            requests
                .iter()
                .filter(|request| matches!(request, Request::Placeholder(_)))
                .count(),
            3
        );
        assert_eq!(
            requests
                .iter()
                .filter(|request| request == &&Request::Failed(Refusal::Exhausted))
                .count(),
            3
        );
        assert!(peak.terminal <= budget.terminal);
        assert!(terminal.live.len() <= 3);
        let below = &shown[3..];
        let requests = settle(&mut store, &mut terminal, &mut peak, below);
        assert!(
            requests
                .iter()
                .all(|request| matches!(request, Request::Placeholder(_)))
        );
        assert!(peak.terminal <= budget.terminal);
        assert_eq!(terminal.live.len(), 3);
        assert_eq!(
            terminal.live.keys().copied().collect::<BTreeSet<_>>(),
            uploaded(&store)
        );
    }

    #[test]
    fn uploads_spread_across_frames_under_the_transmit_budget() {
        let budget = Budget {
            transmit: 1,
            ..Budget::DEFAULT
        };
        let mut store = fresh(budget, 1);
        store.set_capability(KITTY);
        let images = noisy(5, 32);
        let shown: Vec<(&Image, Want)> = images.iter().map(|image| (image, want(4, 2))).collect();
        let mut terminal = Terminal::default();
        let mut peak = Peak::new();
        let mut frames = 0;
        let mut deferred = 0;
        while terminal.live.len() < images.len() && frames < 64 {
            let before = terminal.transmitted;
            frame(&mut store, &mut terminal, &mut peak, &shown);
            assert!(terminal.transmitted - before <= 1);
            deferred += usize::from(store.take_deferred());
            frames += 1;
        }
        assert_eq!(terminal.live.len(), images.len());
        assert!(deferred >= images.len() - 1);
        assert!(terminal.uploads.values().all(|count| *count == 1));
    }

    #[test]
    fn stale_jobs_are_skipped_and_never_enter_the_cache() {
        let scope = scope();
        let mut store = Store::new(Limits::DEFAULT, Budget::DEFAULT, 1, scope);
        store.set_capability(KITTY);
        let left = image([255, 0, 0, 255]);
        let right = image([0, 255, 0, 255]);
        store.begin_frame();
        store.request(&left, want(4, 2));
        let decode = store.take_jobs();
        assert_eq!(decode.len(), 1);
        let mut out = Vec::new();
        store.end_frame(&mut out, Passthrough::None);
        scope.fetch_add(1, Ordering::Relaxed);
        store.begin_frame();
        store.request(&right, want(4, 2));
        store.end_frame(&mut out, Passthrough::None);
        store.begin_frame();
        store.request(&right, want(4, 2));
        store.end_frame(&mut out, Passthrough::None);
        for job in decode {
            assert!(!store.start(job.ticket()));
            assert!(!store.complete(job.run()));
        }
        assert!(!store.sources.contains_key(&left.key()));

        store.begin_frame();
        placed(&mut store, &right, want(4, 2));
        store.end_frame(&mut out, Passthrough::None);
        store.begin_frame();
        store.request(&right, want(6, 3));
        let render = store.take_jobs();
        assert_eq!(render.len(), 1);
        store.end_frame(&mut out, Passthrough::None);
        store.begin_frame();
        store.request(&right, want(8, 4));
        store.end_frame(&mut out, Passthrough::None);
        let ids = store.usage().ids;
        for job in render {
            assert!(!store.start(job.ticket()));
        }
        assert_eq!(store.usage().ids, ids);
        assert_eq!(store.usage().jobs, 0);
        assert!(!text(&out).contains("c=6,r=3"));
    }

    #[test]
    fn abandoned_jobs_return_to_the_queue() {
        let mut store = fresh(Budget::DEFAULT, 1);
        let image = image([1, 2, 3, 255]);
        store.begin_frame();
        store.request(&image, want(4, 2));
        let jobs = store.take_jobs();
        assert_eq!(jobs.len(), 1);
        store.abandon(jobs[0].ticket());
        assert_eq!(store.usage().jobs, 0);
        let again = store.take_jobs();
        assert_eq!(again.len(), 1);
        for job in again {
            assert!(store.complete(job.run()));
        }
    }

    #[test]
    fn resize_and_pan_keep_one_variant_per_image_on_the_terminal() {
        let mut store = fresh(Budget::DEFAULT, 1);
        store.set_capability(KITTY);
        let image = Image::new(Arc::from(png_bytes(&noise(400, 200, 7))));
        let mut terminal = Terminal::default();
        let mut peak = Peak::new();
        for step in 0..40u16 {
            let want = Want {
                crop: (step % 2 == 1).then_some(PixelRect {
                    x: u32::from(step) * 5,
                    y: 0,
                    width: 100,
                    height: 50,
                }),
                cell_px: if step % 3 == 0 { (10, 20) } else { (8, 16) },
                ..want(10 + step % 7, 3 + step % 4)
            };
            let requests = settle(&mut store, &mut terminal, &mut peak, &[(&image, want)]);
            assert!(matches!(requests[0], Request::Placeholder(_)));
            assert_eq!(store.variants.len(), 1);
            assert_eq!(terminal.live.len(), 1, "{:?}", terminal.live);
            assert_eq!(store.usage().ids, 1);
        }
        assert!(peak.ids <= 2);
        assert_eq!(terminal.deleted, terminal.transmitted - 1);
    }

    #[test]
    fn session_switch_retires_images_the_next_frames_do_not_show() {
        let scope = scope();
        let mut store = Store::new(Limits::DEFAULT, Budget::DEFAULT, 1, scope);
        store.set_capability(KITTY);
        let old = noisy(3, 32);
        let new = image([9, 9, 9, 255]);
        let mut terminal = Terminal::default();
        let mut peak = Peak::new();
        let before: Vec<(&Image, Want)> = old.iter().map(|image| (image, want(4, 2))).collect();
        settle(&mut store, &mut terminal, &mut peak, &before);
        assert_eq!(terminal.live.len(), 3);
        scope.fetch_add(1, Ordering::Relaxed);
        frame(&mut store, &mut terminal, &mut peak, &before[..1]);
        assert_eq!(terminal.live.len(), 1);
        settle(&mut store, &mut terminal, &mut peak, &[(&new, want(4, 2))]);
        assert_eq!(terminal.live.len(), 1);
        assert_eq!(
            terminal.live.keys().copied().collect::<BTreeSet<_>>(),
            uploaded(&store)
        );
        assert_eq!(store.usage().ids, 1);
        assert!(
            old.iter()
                .all(|image| !store.sources.contains_key(&image.key()))
        );
    }

    #[test]
    fn large_animated_gifs_are_capped_per_image() {
        let mut store = fresh(Budget::DEFAULT, 1);
        store.set_capability(KITTY);
        let frames: Vec<([u8; 4], u32)> =
            (0..64u8).map(|n| ([n, 255 - n, n / 2, 255], 50)).collect();
        let gif = Image::new(Arc::from(gif_bytes(400, 300, &frames)));
        let mut terminal = Terminal::default();
        let mut peak = Peak::new();
        let requests = settle(
            &mut store,
            &mut terminal,
            &mut peak,
            &[(&gif, want(80, 24))],
        );
        assert!(matches!(requests[0], Request::Placeholder(_)));
        assert!(
            peak.terminal <= Budget::DEFAULT.image + TERMINAL_OVERHEAD,
            "{}",
            peak.terminal
        );
        assert!(peak.memory <= Budget::DEFAULT.memory);
        assert_eq!(terminal.transmitted, 1);
        let shown = store.usage().terminal;
        assert!(shown <= Budget::DEFAULT.image + TERMINAL_OVERHEAD);
        assert!(shown < 400 * 300 * 4 * 64);
    }

    #[test]
    fn scrolling_previewing_and_resizing_stay_bounded_without_orphans() {
        let budget = Budget {
            memory: 6 * MIB,
            terminal: 3 * MIB,
            ..Budget::DEFAULT
        };
        let scope = scope();
        let mut store = Store::new(Limits::DEFAULT, budget, 1, scope);
        store.set_capability(KITTY);
        let images = noisy(40, 160);
        let mut terminal = Terminal::default();
        let mut peak = Peak::new();
        for step in 0..240usize {
            let top = (step * 3 % 70).min(34);
            let cols = if step % 50 < 25 { 16 } else { 12 };
            let mut shown: Vec<(&Image, Want)> = images[top..top + 6]
                .iter()
                .map(|image| (image, want(cols, 4)))
                .collect();
            if step % 40 == 20 {
                shown = vec![(&images[top], want(60, 20))];
            }
            if step % 40 == 21 {
                scope.fetch_add(1, Ordering::Relaxed);
            }
            frame(&mut store, &mut terminal, &mut peak, &shown);
            assert!(store.usage().memory <= budget.memory);
            assert!(store.usage().terminal <= budget.terminal);
            assert_eq!(
                terminal.live.keys().copied().collect::<BTreeSet<_>>(),
                uploaded(&store)
            );
        }
        assert!(peak.memory <= budget.memory, "{}", peak.memory);
        assert!(peak.terminal <= budget.terminal, "{}", peak.terminal);
        assert!(peak.jobs <= budget.jobs);
        let mut out = Vec::new();
        store.clear_owned(&mut out, Passthrough::None);
        terminal.apply(&out);
        assert!(terminal.live.is_empty());
        assert_eq!(store.usage().ids, 0);
    }
}
