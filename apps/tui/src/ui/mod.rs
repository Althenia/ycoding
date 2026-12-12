mod ansi;
mod backend;
#[cfg(any(windows, test))]
mod console;
mod images;
#[cfg(any(target_os = "macos", target_os = "linux", test))]
pub(crate) mod progress;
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
    ansi::diff(None, &render(frame), crate::ink::Depth::True, &mut bytes);
    bytes
}

#[cfg(test)]
pub(crate) fn diff(previous: Option<&iocraft::Canvas>, next: &iocraft::Canvas) -> Vec<u8> {
    let mut bytes = Vec::new();
    ansi::diff(previous, next, crate::ink::Depth::True, &mut bytes);
    bytes
}
