use crate::{
    clipboard::File,
    graphics::{
        Picture, Slice,
        decode::{self, Limits, PixelRect},
        store::Image,
    },
};
use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Weak},
};

const LOADING: usize = 4;
pub(crate) const THUMB_COLS: usize = 10;
pub(crate) const THUMB_ROWS: usize = 3;
pub(crate) const THUMB_GAP: usize = 2;

#[derive(Clone, Debug)]
pub(crate) enum Remote {
    Loading,
    Ready(Image),
    Failed(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Source {
    Draft(usize),
    Picture(Picture, String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Preview {
    pub source: Source,
    pub zoom: u8,
    pub original: bool,
    pub center: (u16, u16),
}

impl Preview {
    pub(crate) fn new(source: Source) -> Self {
        Self {
            source,
            zoom: 0,
            original: false,
            center: (500, 500),
        }
    }
}

type Sizes = BTreeMap<[u8; 32], Option<(u32, u32)>>;

#[derive(Default)]
pub(crate) struct Pictures {
    local: RefCell<Vec<(Weak<File>, Image)>>,
    remote: BTreeMap<String, Remote>,
    wanted: RefCell<BTreeSet<String>>,
    sizes: RefCell<Sizes>,
    session: Option<String>,
    pub cell_px: (u16, u16),
}

impl Pictures {
    pub(crate) fn local(&self, file: &Arc<File>) -> Image {
        let mut local = self.local.borrow_mut();
        local.retain(|(weak, _)| weak.strong_count() > 0);
        if let Some((_, image)) = local
            .iter()
            .find(|(weak, _)| std::ptr::eq(weak.as_ptr(), Arc::as_ptr(file)))
        {
            return image.clone();
        }
        let image = Image::new(Arc::from(file.bytes.as_slice()));
        local.push((Arc::downgrade(file), image.clone()));
        image
    }

    pub(crate) fn resolve(&self, picture: &mut Picture) {
        if let Picture::Attachment(digest) = picture {
            match self.remote(digest) {
                Some(Remote::Ready(image)) => *picture = Picture::Ready(image.clone()),
                Some(Remote::Failed(error)) => {
                    *picture = Picture::Missing(Arc::from(error.as_str()));
                }
                Some(Remote::Loading) | None => {}
            }
        }
    }

    pub(crate) fn remote(&self, digest: &str) -> Option<&Remote> {
        let found = self.remote.get(digest);
        if found.is_none() {
            self.wanted.borrow_mut().insert(digest.to_owned());
        }
        found
    }

    pub(crate) fn scope(&mut self, session: Option<&str>) {
        if self.session.as_deref() != session {
            self.session = session.map(str::to_owned);
            self.forget_remote();
        }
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

    pub(crate) fn take_wanted(&mut self) -> Vec<String> {
        let loading = self
            .remote
            .values()
            .filter(|remote| matches!(remote, Remote::Loading))
            .count();
        let wanted = std::mem::take(&mut *self.wanted.borrow_mut());
        let next: Vec<String> = wanted
            .into_iter()
            .filter(|digest| !self.remote.contains_key(digest))
            .take(LOADING.saturating_sub(loading))
            .collect();
        for digest in &next {
            self.remote.insert(digest.clone(), Remote::Loading);
        }
        next
    }

    pub(crate) fn loaded(&mut self, digest: String, result: std::io::Result<Vec<u8>>) {
        self.remote.insert(
            digest,
            match result {
                Ok(bytes) => Remote::Ready(Image::new(Arc::from(bytes))),
                Err(error) => Remote::Failed(error.to_string()),
            },
        );
    }

    fn forget_remote(&mut self) {
        self.remote.clear();
        self.wanted.borrow_mut().clear();
    }

    pub(crate) fn size(&self, image: &Image) -> Option<(u32, u32)> {
        *self
            .sizes
            .borrow_mut()
            .entry(image.key())
            .or_insert_with(|| {
                decode::probe(image.bytes(), &Limits::DEFAULT)
                    .ok()
                    .map(|(_, width, height)| (width, height))
            })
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
        drop(file);
        let other = Arc::new(File {
            name: "blue.png".into(),
            mime: "image/png",
            bytes: png_bytes(&solid(4, 2, [0, 0, 255, 255])),
        });
        assert_ne!(first, pictures.local(&other));
        assert_eq!(pictures.local.borrow().len(), 1);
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
}
