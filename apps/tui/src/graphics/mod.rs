#![cfg_attr(not(test), allow(dead_code))]

pub(crate) mod decode;
pub(crate) mod kitty;
pub(crate) mod store;

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

pub(crate) static SCOPE: AtomicU64 = AtomicU64::new(0);

/// Marks the visible image set as replaced (Session switch, preview close):
/// the store deletes every terminal image the following frames do not show.
pub(crate) fn retire() {
    SCOPE.fetch_add(1, Ordering::Relaxed);
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(crate) enum Picture {
    Ready(store::Image),
    Overlay(store::Image),
    Attachment(String),
    Missing(Arc<str>),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Slice {
    pub picture: Picture,
    pub generated: Option<Arc<crate::attachment::Generated>>,
    pub label: Arc<str>,
    pub col: u16,
    pub row: u16,
    pub cols: u16,
    pub rows: u16,
    pub crop: Option<decode::PixelRect>,
    pub background: [u8; 3],
}

impl Slice {
    pub(crate) fn rows(
        picture: Picture,
        label: &str,
        col: u16,
        cols: u16,
        rows: u16,
        background: [u8; 3],
    ) -> impl Iterator<Item = Self> {
        let label: Arc<str> = Arc::from(crate::terminal::safe(label).as_ref());
        (0..rows).map(move |row| Self {
            picture: picture.clone(),
            generated: None,
            label: label.clone(),
            col,
            row,
            cols,
            rows,
            crop: None,
            background,
        })
    }
}
