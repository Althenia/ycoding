pub(crate) const INSET: usize = 3;
pub(crate) const RIGHT: usize = 4;
pub(crate) const LEAD: usize = 3;

pub(crate) fn viewport(height: usize) -> usize {
    height.saturating_sub(17).clamp(1, 16)
}

pub(crate) fn top(height: usize) -> usize {
    if height <= 24 { 1 } else { 2 }
}
