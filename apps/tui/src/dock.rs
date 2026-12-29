pub(crate) const INSET: usize = 3;
pub(crate) const RIGHT: usize = 4;

pub(crate) struct Layout {
    pub height: usize,
    pub tabs: usize,
    pub body: std::ops::Range<usize>,
    pub note: usize,
    pub hints: usize,
}

pub(crate) fn layout(room: usize) -> Layout {
    let height = room.min(26);
    let hints = height.saturating_sub(1 + usize::from(height >= 10));
    let note = hints.saturating_sub(1 + usize::from(height >= 14));
    let end = if height >= 4 {
        note - usize::from(height >= 16)
    } else {
        hints.max(1).min(height)
    };
    let start = (usize::from(height >= 3) + usize::from(height >= 11)).max(end.saturating_sub(14));
    Layout {
        height,
        tabs: start.saturating_sub(2).min(3),
        body: start..end,
        note,
        hints,
    }
}
