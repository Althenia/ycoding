use ycoding_client::atelier::spec::Layout;

use crate::presentation::tokens;

pub(crate) const HEAD_MIN: f32 = 57.;
pub(crate) const CONTROLS: f32 = tokens::INSPECTOR;
pub(crate) const SPLIT_ABOVE: f32 = 810.;
pub(crate) const WRAP_AT: f32 = 535.;
pub(crate) const SHORT_WINDOW: f32 = 830.;
pub(crate) const COMPACT_WINDOW: f32 = 725.;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Frame {
    pub split: bool,
    pub wrap: bool,
    pub radius: f32,
    pub title: f32,
    pub head_min: f32,
    pub head_pad: [f32; 4],
}

pub(crate) fn stage_height(window: f32, split: bool, expanded: bool) -> f32 {
    if expanded {
        560.
    } else if split && window <= COMPACT_WINDOW {
        240.
    } else if split && window <= SHORT_WINDOW {
        290.
    } else if split {
        (window * 0.38).clamp(302., 400.)
    } else {
        280.
    }
}

impl Frame {
    pub(crate) fn at_height(mut self, window: f32) -> Self {
        let (head_min, pad) = if window <= COMPACT_WINDOW {
            (43., 4.)
        } else if window <= SHORT_WINDOW {
            (49., 7.)
        } else {
            return self;
        };
        self.head_min = head_min;
        if !self.wrap {
            self.head_pad[0] = pad;
            self.head_pad[2] = pad;
        }
        self
    }
}

pub(crate) fn frame(width: f32, layout: Layout, expanded: bool) -> Frame {
    let staged = matches!(layout, Layout::Wide | Layout::Split);
    let wide = width > SPLIT_ABOVE;
    let wrap = width <= WRAP_AT;
    Frame {
        split: staged && wide && !expanded,
        wrap,
        radius: match (staged, wide) {
            (false, _) => 8.,
            (true, true) => 20.,
            (true, false) => 16.,
        },
        title: if wide { 16. } else { 14. },
        head_min: HEAD_MIN,
        head_pad: if wrap {
            [9., 11., 9., 11.]
        } else {
            [10., 15., 10., 19.]
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_stage_is_240_290_then_302_to_400_tall_with_the_window_and_560_when_expanded() {
        assert_eq!(stage_height(600., true, false), 240.);
        assert_eq!(stage_height(725., true, false), 240.);
        assert_eq!(stage_height(726., true, false), 290.);
        assert_eq!(stage_height(830., true, false), 290.);
        assert_eq!(stage_height(831., true, false), 831. * 0.38);
        assert_eq!(stage_height(900., true, false), 342.);
        assert_eq!(stage_height(1400., true, false), 400.);
        assert_eq!(stage_height(600., false, false), 280.);
        assert_eq!(stage_height(600., true, true), 560.);
    }

    #[test]
    fn the_controls_column_appears_only_above_810_and_never_when_expanded() {
        assert!(!frame(810., Layout::Wide, false).split);
        assert!(frame(811., Layout::Wide, false).split);
        assert!(frame(811., Layout::Split, false).split);
        assert!(!frame(1200., Layout::Wide, true).split);
        assert!(!frame(1200., Layout::Inline, false).split);
        assert_eq!(CONTROLS, 263.);
    }

    #[test]
    fn the_viewer_is_20_px_round_down_to_810_then_16_and_plain_inline_blocks_keep_8() {
        assert_eq!(frame(1000., Layout::Wide, false).radius, 20.);
        assert_eq!(frame(811., Layout::Split, false).radius, 20.);
        assert_eq!(frame(810., Layout::Wide, false).radius, 16.);
        assert_eq!(frame(1000., Layout::Inline, false).radius, 8.);
    }

    #[test]
    fn the_head_is_57_px_tall_and_wraps_with_tighter_padding_at_535() {
        let roomy = frame(536., Layout::Wide, false);
        let tight = frame(535., Layout::Wide, false);
        assert_eq!((roomy.head_min, tight.head_min), (57., 57.));
        assert!(!roomy.wrap && tight.wrap);
        assert_eq!(roomy.head_pad, [10., 15., 10., 19.]);
        assert_eq!(tight.head_pad, [9., 11., 9., 11.]);
    }

    #[test]
    fn the_head_shortens_to_49_then_43_in_short_and_compact_windows() {
        let tall = frame(1000., Layout::Wide, false);
        assert_eq!(tall.at_height(831.), tall);
        let short = tall.at_height(830.);
        assert_eq!((short.head_min, short.head_pad), (49., [7., 15., 7., 19.]));
        let compact = tall.at_height(725.);
        assert_eq!(
            (compact.head_min, compact.head_pad),
            (43., [4., 15., 4., 19.])
        );
        let wrapped = frame(535., Layout::Wide, false).at_height(600.);
        assert_eq!(
            (wrapped.head_min, wrapped.head_pad),
            (43., [9., 11., 9., 11.])
        );
    }

    #[test]
    fn the_title_steps_down_from_16_to_14_at_810() {
        assert_eq!(frame(811., Layout::Wide, false).title, 16.);
        assert_eq!(frame(810., Layout::Wide, false).title, 14.);
    }
}
