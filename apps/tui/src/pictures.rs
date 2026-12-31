use crate::{
    clipboard::File,
    graphics::{
        self, Picture, Slice,
        decode::{self, Limits, MIB, PixelRect, Refusal},
        store::{self, Image, Key},
    },
};
use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Weak},
};

const LOADING: usize = 4;
const REMOTE_BYTES: u64 = 64 * MIB;
const REMOTE_ENTRIES: usize = 256;
const SIZES: usize = 1024;
pub(crate) const THUMB_COLS: usize = 10;
pub(crate) const THUMB_ROWS: usize = 3;
pub(crate) const THUMB_GAP: usize = 2;

#[derive(Clone, Debug)]
pub(crate) enum Remote {
    Loading,
    Deferred(u64),
    Ready(Image),
    Failed(String),
}

#[derive(Debug)]
struct Entry {
    state: Remote,
    touched: Cell<u64>,
}

impl Entry {
    fn bytes(&self) -> u64 {
        match &self.state {
            Remote::Ready(image) => image.bytes().len() as u64,
            Remote::Loading | Remote::Deferred(_) | Remote::Failed(_) => 0,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Source {
    Draft(usize),
    Picture(Picture, String),
    Generated(Arc<crate::attachment::Generated>),
}

impl Source {
    pub(crate) fn from_slice(slice: &Slice) -> Self {
        match &slice.generated {
            Some(image) => Self::Generated(Arc::clone(image)),
            None => Self::Picture(slice.picture.clone(), slice.label.to_string()),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Save {
    Pending(u64),
    Saved(String),
    Unconfirmed,
    Failed(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Preview {
    pub source: Source,
    pub zoom: u8,
    pub original: bool,
    pub center: (u16, u16),
    pub save: Option<Save>,
}

impl Preview {
    pub(crate) fn new(source: Source) -> Self {
        Self {
            source,
            zoom: 0,
            original: false,
            center: (500, 500),
            save: None,
        }
    }
}

type Sizes = BTreeMap<Key, Option<(decode::Format, u32, u32)>>;

pub(crate) fn format_label(format: decode::Format) -> &'static str {
    match format {
        decode::Format::Png => "PNG",
        decode::Format::Jpeg => "JPEG",
        decode::Format::WebP => "WebP",
        decode::Format::Gif => "GIF",
    }
}

#[derive(Default)]
pub(crate) struct Pictures {
    local: RefCell<Vec<(Weak<File>, Key)>>,
    remote: BTreeMap<String, Entry>,
    tick: u64,
    wanted: RefCell<BTreeSet<String>>,
    sizes: RefCell<Sizes>,
    session: Option<String>,
    pub cell_px: (u16, u16),
}

impl Pictures {
    pub(crate) fn local(&self, file: &Arc<File>) -> Image {
        let mut local = self.local.borrow_mut();
        local.retain(|(weak, _)| weak.strong_count() > 0);
        let key = match local
            .iter()
            .find(|(weak, _)| std::ptr::eq(weak.as_ptr(), Arc::as_ptr(file)))
        {
            Some((_, key)) => *key,
            None => {
                let key = store::digest(&file.bytes);
                local.push((Arc::downgrade(file), key));
                key
            }
        };
        Image::attached(Arc::clone(file), key)
    }

    pub(crate) fn resolve(&self, picture: &mut Picture) {
        if let Picture::Attachment(digest) = picture {
            match self.remote(digest) {
                Some(Remote::Ready(image)) => *picture = Picture::Ready(image.clone()),
                Some(Remote::Failed(error)) => {
                    *picture = Picture::Missing(Arc::from(error.as_str()));
                }
                Some(Remote::Deferred(_)) => {
                    *picture = Picture::Missing(Arc::from(Refusal::Exhausted.to_string()));
                }
                Some(Remote::Loading) | None => {}
            }
        }
    }

    pub(crate) fn remote(&self, digest: &str) -> Option<&Remote> {
        let found = self.remote.get(digest);
        if let Some(entry) = found {
            entry.touched.set(self.tick);
        }
        if found.is_none_or(|entry| matches!(entry.state, Remote::Deferred(_))) {
            self.wanted.borrow_mut().insert(digest.to_owned());
        }
        found.map(|entry| &entry.state)
    }

    pub(crate) fn retry(&mut self, digest: &str) {
        if self
            .remote
            .get(digest)
            .is_some_and(|entry| matches!(entry.state, Remote::Failed(_)))
        {
            self.remote.remove(digest);
            self.wanted.borrow_mut().insert(digest.into());
        }
    }

    pub(crate) fn scope(&mut self, session: Option<&str>) {
        if self.session.as_deref() != session {
            self.session = session.map(str::to_owned);
            self.forget_remote();
            self.sizes.borrow_mut().clear();
            graphics::retire();
        }
    }

    pub(crate) fn disconnected(&mut self) {
        self.remote
            .retain(|_, entry| !matches!(entry.state, Remote::Loading));
        self.wanted.borrow_mut().clear();
    }

    pub(crate) fn loaded_for(
        &mut self,
        session: &str,
        digest: String,
        result: std::io::Result<Vec<u8>>,
    ) -> bool {
        if self.session.as_deref() != Some(session) {
            return false;
        }
        self.loaded(digest, result);
        true
    }

    fn held(&self) -> u64 {
        self.remote.values().map(Entry::bytes).sum()
    }

    fn evict(&mut self, keep: u64) {
        let recent = self.tick.saturating_sub(1);
        let mut held = self.held();
        while held > keep || self.remote.len() > REMOTE_ENTRIES {
            let Some((digest, bytes)) = self
                .remote
                .iter()
                .filter(|(_, entry)| {
                    entry.touched.get() < recent && !matches!(entry.state, Remote::Loading)
                })
                .min_by_key(|(_, entry)| entry.touched.get())
                .map(|(digest, entry)| (digest.clone(), entry.bytes()))
            else {
                return;
            };
            self.remote.remove(&digest);
            held -= bytes;
        }
    }

    pub(crate) fn take_wanted(&mut self) -> Vec<String> {
        self.tick += 1;
        let wanted = std::mem::take(&mut *self.wanted.borrow_mut());
        let required = wanted
            .iter()
            .filter_map(|digest| match self.remote.get(digest)?.state {
                Remote::Deferred(bytes) => Some(bytes),
                _ => None,
            })
            .max()
            .unwrap_or(1);
        self.evict(REMOTE_BYTES.saturating_sub(required));
        let loading = self
            .remote
            .values()
            .filter(|entry| matches!(entry.state, Remote::Loading))
            .count();
        let remaining = REMOTE_BYTES.saturating_sub(self.held());
        let mut slots = LOADING.saturating_sub(loading);
        let mut next = Vec::new();
        for digest in wanted {
            let required = match self.remote.get(&digest).map(|entry| &entry.state) {
                Some(Remote::Deferred(bytes)) => *bytes,
                Some(_) => continue,
                None => 1,
            };
            let room = remaining >= required;
            let state = if room && slots > 0 {
                slots -= 1;
                next.push(digest.clone());
                Remote::Loading
            } else if room {
                continue;
            } else {
                Remote::Deferred(required)
            };
            self.remote.insert(
                digest,
                Entry {
                    state,
                    touched: Cell::new(self.tick),
                },
            );
        }
        next
    }

    pub(crate) fn loaded(&mut self, digest: String, result: std::io::Result<Vec<u8>>) {
        self.remote.remove(&digest);
        let state = match result {
            Ok(bytes) if bytes.len() as u64 > Limits::DEFAULT.encoded => {
                Remote::Failed("Image exceeds the attachment limit".into())
            }
            Ok(bytes) => {
                let length = bytes.len() as u64;
                self.evict(REMOTE_BYTES.saturating_sub(length));
                if self.held() + length > REMOTE_BYTES {
                    Remote::Deferred(length)
                } else {
                    Remote::Ready(Image::new(Arc::from(bytes)))
                }
            }
            Err(error) => Remote::Failed(error.to_string()),
        };
        self.remote.insert(
            digest,
            Entry {
                state,
                touched: Cell::new(self.tick),
            },
        );
        self.evict(REMOTE_BYTES);
    }

    fn forget_remote(&mut self) {
        self.remote.clear();
        self.wanted.borrow_mut().clear();
    }

    pub(crate) fn info(&self, image: &Image) -> Option<(decode::Format, u32, u32)> {
        let mut sizes = self.sizes.borrow_mut();
        if sizes.len() >= SIZES && !sizes.contains_key(&image.key()) {
            sizes.clear();
        }
        *sizes
            .entry(image.key())
            .or_insert_with(|| decode::probe(image.bytes(), &Limits::DEFAULT).ok())
    }

    pub(crate) fn size(&self, image: &Image) -> Option<(u32, u32)> {
        self.info(image).map(|(_, width, height)| (width, height))
    }

    pub(crate) fn cell(&self) -> (u32, u32) {
        decode::cell_px(self.cell_px)
    }

    pub(crate) fn fit_cells(&self, image: &Image, cols: usize, rows: usize) -> (usize, usize) {
        let Some((width, height)) = self.size(image) else {
            return (cols.max(1), rows.clamp(1, 3));
        };
        let (cell_width, cell_height) = self.cell();
        let (fit_width, fit_height) = decode::fit(
            (width, height),
            (cols as u32 * cell_width, rows as u32 * cell_height),
            false,
        );
        (
            (fit_width.div_ceil(cell_width) as usize).clamp(1, cols.max(1)),
            (fit_height.div_ceil(cell_height) as usize).clamp(1, rows.max(1)),
        )
    }

    pub(crate) fn crop(
        &self,
        image: &Image,
        preview: &Preview,
        box_cells: (usize, usize),
    ) -> Option<PixelRect> {
        let (width, height) = self.size(image)?;
        if preview.zoom == 0 && !preview.original {
            return None;
        }
        let (cell_width, cell_height) = self.cell();
        let (crop_width, crop_height) = if preview.original {
            (
                (box_cells.0 as u32 * cell_width).min(width),
                (box_cells.1 as u32 * cell_height).min(height),
            )
        } else {
            let scale = 1_u32 << preview.zoom.min(6);
            ((width / scale).max(1), (height / scale).max(1))
        };
        let at = |permille: u16, total: u32| {
            (u64::from(permille.min(1000)) * u64::from(total) / 1000) as u32
        };
        let left = at(preview.center.0, width)
            .saturating_sub(crop_width / 2)
            .min(width - crop_width);
        let top = at(preview.center.1, height)
            .saturating_sub(crop_height / 2)
            .min(height - crop_height);
        Some(PixelRect {
            x: left,
            y: top,
            width: crop_width,
            height: crop_height,
        })
    }
}

pub(crate) fn thumbnails(
    pictures: &Pictures,
    files: &[(Image, String)],
    left: usize,
    width: usize,
    background: [u8; 3],
) -> Vec<Vec<Slice>> {
    let mut rows = vec![Vec::new(); THUMB_ROWS];
    let mut col = left;
    for (image, name) in files {
        if col + THUMB_COLS > width {
            break;
        }
        let (cols, height) = pictures.fit_cells(image, THUMB_COLS, THUMB_ROWS);
        for slice in Slice::rows(
            Picture::Ready(image.clone()),
            name,
            col as u16,
            cols as u16,
            height as u16,
            background,
        ) {
            rows[usize::from(slice.row)].push(slice);
        }
        col += THUMB_COLS + THUMB_GAP;
    }
    rows
}

pub(crate) fn thumbnail_at(left: usize, count: usize, col: usize) -> Option<usize> {
    let offset = col.checked_sub(left)?;
    let index = offset / (THUMB_COLS + THUMB_GAP);
    (index < count && offset % (THUMB_COLS + THUMB_GAP) < THUMB_COLS).then_some(index)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graphics::decode::tests::{png_bytes, solid};

    #[test]
    fn remote_reads_are_requested_once_and_bounded() {
        let mut pictures = Pictures::default();
        for digest in ["a", "b", "c", "d", "e", "f"] {
            assert!(pictures.remote(digest).is_none());
        }
        assert_eq!(pictures.take_wanted(), ["a", "b", "c", "d"]);
        assert!(pictures.remote("a").is_some());
        assert!(pictures.take_wanted().is_empty());
        pictures.loaded("a".into(), Ok(png_bytes(&solid(4, 2, [1, 2, 3, 255]))));
        pictures.loaded("b".into(), Err(std::io::Error::other("gone")));
        assert!(matches!(pictures.remote("a"), Some(Remote::Ready(_))));
        assert!(matches!(pictures.remote("b"), Some(Remote::Failed(text)) if text == "gone"));
        assert!(pictures.remote("e").is_none());
        assert_eq!(pictures.take_wanted(), ["e"]);
    }

    #[test]
    fn local_images_are_hashed_once_per_attachment() {
        let pictures = Pictures::default();
        let file = Arc::new(File {
            name: "red.png".into(),
            mime: "image/png",
            bytes: png_bytes(&solid(4, 2, [255, 0, 0, 255])),
        });
        let first = pictures.local(&file);
        assert_eq!(first, pictures.local(&file));
        assert_eq!(pictures.local.borrow().len(), 1);
        assert_eq!(first.bytes().as_ptr(), file.bytes.as_ptr());
        assert_eq!(first.bytes(), png_bytes(&solid(4, 2, [255, 0, 0, 255])));
        let first = {
            let image = first;
            image.key()
        };
        drop(file);
        let other = Arc::new(File {
            name: "blue.png".into(),
            mime: "image/png",
            bytes: png_bytes(&solid(4, 2, [0, 0, 255, 255])),
        });
        assert_ne!(first, pictures.local(&other).key());
        assert_eq!(pictures.local.borrow().len(), 1);
    }

    #[test]
    fn remote_attachments_stay_within_the_byte_budget_and_defer_when_full() {
        let mut pictures = Pictures::default();
        let chunk = (REMOTE_BYTES / 4) as usize;
        let digests: Vec<String> = (0..12).map(|index| format!("d{index:02}")).collect();
        let mut peak = 0;
        for window in digests.chunks(4) {
            for _ in 0..3 {
                for digest in window {
                    pictures.remote(digest);
                }
                for digest in pictures.take_wanted() {
                    let fill = digest.bytes().last().unwrap_or_default();
                    pictures.loaded(digest, Ok(vec![fill; chunk]));
                    peak = peak.max(pictures.held());
                }
            }
            assert!(
                window
                    .iter()
                    .all(|digest| matches!(pictures.remote(digest), Some(Remote::Ready(_))))
            );
        }
        assert!(peak <= REMOTE_BYTES, "{peak}");
        for digest in &digests[8..] {
            pictures.remote(digest);
        }
        pictures.remote("extra");
        assert!(pictures.take_wanted().is_empty());
        let mut extra = Picture::Attachment("extra".into());
        pictures.resolve(&mut extra);
        assert_eq!(
            extra,
            Picture::Missing(Arc::from(Refusal::Exhausted.to_string()))
        );
        for _ in 0..2 {
            pictures.remote("extra");
            pictures.take_wanted();
        }
        assert!(matches!(pictures.remote("extra"), Some(Remote::Loading)));
        assert!(pictures.held() <= REMOTE_BYTES);
    }

    #[test]
    fn generated_image_rejects_remote_bytes_past_the_cache_budget() {
        let mut pictures = Pictures::default();
        pictures.scope(Some("ses_a"));
        let size = Limits::DEFAULT.encoded as usize;
        for digest in ["a", "b", "c", "d"] {
            pictures.remote(digest);
        }
        assert_eq!(pictures.take_wanted(), ["a", "b", "c", "d"]);
        for digest in ["a", "b", "c", "d"] {
            assert!(pictures.loaded_for("ses_a", digest.into(), Ok(vec![0; size])));
            assert!(pictures.held() <= REMOTE_BYTES);
        }
        assert!(matches!(pictures.remote("d"), Some(Remote::Deferred(_))));
        assert!(pictures.take_wanted().is_empty());
        pictures.remote("d");
        assert_eq!(pictures.take_wanted(), ["d"]);
    }

    #[test]
    fn generated_image_disconnect_drops_the_lost_read_not_an_existing_original() {
        let mut pictures = Pictures::default();
        pictures.scope(Some("ses_a"));
        pictures.remote("first");
        pictures.remote("second");
        assert_eq!(pictures.take_wanted(), ["first", "second"]);
        let bytes = png_bytes(&solid(2, 2, [1, 2, 3, 255]));
        assert!(pictures.loaded_for("ses_a", "first".into(), Ok(bytes.clone())));
        pictures.disconnected();
        assert!(
            matches!(pictures.remote("first"),Some(Remote::Ready(image)) if image.bytes()==bytes)
        );
        assert!(pictures.remote("second").is_none());
        assert_eq!(pictures.take_wanted(), ["second"]);
        assert!(pictures.take_wanted().is_empty());
    }

    #[test]
    fn session_scope_drops_remote_images_and_retires_terminal_images() {
        let mut pictures = Pictures::default();
        pictures.scope(Some("ses_a"));
        pictures.remote("a");
        assert_eq!(pictures.take_wanted(), ["a"]);
        assert!(pictures.loaded_for(
            "ses_a",
            "a".into(),
            Ok(png_bytes(&solid(2, 2, [1, 1, 1, 255])))
        ));
        let before = crate::graphics::SCOPE.load(std::sync::atomic::Ordering::Relaxed);
        pictures.scope(Some("ses_b"));
        assert!(crate::graphics::SCOPE.load(std::sync::atomic::Ordering::Relaxed) > before);
        assert!(pictures.held() == 0);
        assert!(!pictures.loaded_for("ses_a", "a".into(), Ok(vec![1])));
        assert!(pictures.remote.is_empty());
    }

    #[test]
    fn preview_crops_follow_zoom_original_and_pan() {
        let pictures = Pictures {
            cell_px: (10, 20),
            ..Pictures::default()
        };
        let image = Image::new(Arc::from(png_bytes(&solid(400, 200, [0, 0, 0, 255]))));
        let mut preview = Preview::new(Source::Draft(0));
        assert_eq!(pictures.crop(&image, &preview, (10, 5)), None);
        preview.zoom = 1;
        assert_eq!(
            pictures.crop(&image, &preview, (10, 5)),
            Some(PixelRect {
                x: 100,
                y: 50,
                width: 200,
                height: 100
            })
        );
        preview.center = (1000, 0);
        assert_eq!(
            pictures.crop(&image, &preview, (10, 5)),
            Some(PixelRect {
                x: 200,
                y: 0,
                width: 200,
                height: 100
            })
        );
        preview.original = true;
        preview.center = (500, 500);
        assert_eq!(
            pictures.crop(&image, &preview, (10, 5)),
            Some(PixelRect {
                x: 150,
                y: 50,
                width: 100,
                height: 100
            })
        );
        assert_eq!(pictures.fit_cells(&image, 10, 3), (10, 3));
        assert_eq!(thumbnail_at(3, 2, 3), Some(0));
        assert_eq!(thumbnail_at(3, 2, 13), None);
        assert_eq!(thumbnail_at(3, 2, 15), Some(1));
        assert_eq!(thumbnail_at(3, 2, 27), None);
    }

    #[test]
    fn info_reports_detected_format_and_dimensions() {
        let pictures = Pictures::default();
        let png = Image::new(Arc::from(png_bytes(&solid(16, 8, [10, 20, 30, 255]))));
        assert_eq!(pictures.info(&png), Some((decode::Format::Png, 16, 8)));
        assert_eq!(format_label(decode::Format::Png), "PNG");
        assert_eq!(format_label(decode::Format::Gif), "GIF");
        assert_eq!(format_label(decode::Format::Jpeg), "JPEG");
        assert_eq!(format_label(decode::Format::WebP), "WebP");
    }
}
