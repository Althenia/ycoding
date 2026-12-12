mod ansi;
mod backend;
#[cfg(any(windows, test))]
mod console;
mod images;
mod screen;
#[cfg(windows)]
mod windows;

pub(crate) use backend::Terminal;
#[cfg(test)]
pub(crate) use backend::render;
#[cfg(test)]
pub(crate) use screen::color;
#[cfg(windows)]
pub(crate) use windows::Shutdown;

use crate::terminal::Frame;

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Scene {
    pub frame: Frame,
}

#[cfg(all(test, unix))]
pub(crate) fn ansi(frame: &Frame) -> Vec<u8> {
    let mut bytes = Vec::new();
    ansi::diff(None, &render(frame), false, &mut bytes);
    bytes
}
