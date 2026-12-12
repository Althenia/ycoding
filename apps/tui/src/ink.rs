use crate::{session::App, style::Color};

/// How many colours the terminal shows. Frames are drawn in truecolour and quantized on output.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Depth {
    None,
    Ansi16,
    Ansi256,
    True,
}

pub(crate) fn detect(no_color: bool, colorterm: Option<&str>, term: Option<&str>) -> Depth {
    if no_color {
        return Depth::None;
    }
    if colorterm.is_some_and(|value| matches!(value, "truecolor" | "24bit")) {
        return Depth::True;
    }
    match term {
        Some(term) if term.contains("direct") => Depth::True,
        Some(term) if term.contains("256") => Depth::Ansi256,
        Some("dumb") => Depth::None,
        _ => Depth::Ansi16,
    }
}

pub(crate) fn depth() -> Depth {
    if cfg!(test) {
        return Depth::True;
    }
    static DEPTH: std::sync::OnceLock<Depth> = std::sync::OnceLock::new();
    *DEPTH.get_or_init(|| {
        detect(
            std::env::var_os("NO_COLOR").is_some_and(|value| !value.is_empty()),
            std::env::var("COLORTERM").ok().as_deref(),
            std::env::var("TERM").ok().as_deref(),
        )
    })
}

/// The xterm-256 index nearest to a colour, from the 6x6x6 cube or the grey ramp.
pub(crate) fn ansi256(r: u8, g: u8, b: u8) -> u8 {
    let level = |value: u8| -> usize {
        if value < 48 {
            0
        } else if value < 115 {
            1
        } else {
            usize::from(value - 35) / 40
        }
    };
    let steps = [0u8, 95, 135, 175, 215, 255];
    let (ri, gi, bi) = (level(r), level(g), level(b));
    let cube = (steps[ri], steps[gi], steps[bi]);
    let average = (u32::from(r) + u32::from(g) + u32::from(b)) / 3;
    let grey_index = if average > 238 {
        23
    } else {
        average.saturating_sub(3) / 10
    };
    let grey = (8 + 10 * grey_index) as u8;
    let distance = |(x, y, z): (u8, u8, u8)| {
        let d = |a: u8, b: u8| (i32::from(a) - i32::from(b)).pow(2);
        d(x, r) + d(y, g) + d(z, b)
    };
    if distance((grey, grey, grey)) < distance(cube) {
        232 + grey_index as u8
    } else {
        16 + (36 * ri + 6 * gi + bi) as u8
    }
}

/// The ANSI role a colour plays: a grey step for neutral colours, else the hue family, bright
/// when the colour is light.
pub(crate) fn ansi16(r: u8, g: u8, b: u8) -> u8 {
    let [l, a, bb] = oklab(r, g, b);
    let chroma = (a * a + bb * bb).sqrt();
    if chroma < 0.05 {
        return match l {
            l if l < 0.32 => 0,
            l if l < 0.6 => 8,
            l if l < 0.85 => 7,
            _ => 15,
        };
    }
    let hue = bb.atan2(a).to_degrees().rem_euclid(360.0);
    let family = match hue {
        h if !(45.0..345.0).contains(&h) => 1,
        h if h < 120.0 => 3,
        h if h < 180.0 => 2,
        h if h < 230.0 => 6,
        h if h < 300.0 => 4,
        _ => 5,
    };
    if l > 0.62 { family + 8 } else { family }
}

fn linear(channel: u8) -> f64 {
    let value = f64::from(channel) / 255.0;
    if value <= 0.04045 {
        value / 12.92
    } else {
        ((value + 0.055) / 1.055).powf(2.4)
    }
}

fn encode(value: f64) -> u8 {
    let value = value.clamp(0.0, 1.0);
    let value = if value <= 0.003_130_8 {
        value * 12.92
    } else {
        1.055 * value.powf(1.0 / 2.4) - 0.055
    };
    (value * 255.0).round() as u8
}

fn oklab(r: u8, g: u8, b: u8) -> [f64; 3] {
    let (r, g, b) = (linear(r), linear(g), linear(b));
    let l = (0.412_221_470_8 * r + 0.536_332_536_3 * g + 0.051_445_992_9 * b).cbrt();
    let m = (0.211_903_498_2 * r + 0.680_699_545_1 * g + 0.107_396_956_6 * b).cbrt();
    let s = (0.088_302_461_9 * r + 0.281_718_837_6 * g + 0.629_978_700_5 * b).cbrt();
    [
        0.210_454_255_3 * l + 0.793_617_785 * m - 0.004_072_046_8 * s,
        1.977_998_495_1 * l - 2.428_592_205 * m + 0.450_593_709_9 * s,
        0.025_904_037_1 * l + 0.782_771_766_2 * m - 0.808_675_766 * s,
    ]
}

fn from_oklab([l, a, b]: [f64; 3]) -> Color {
    let l_ = (l + 0.396_337_777_4 * a + 0.215_803_757_3 * b).powi(3);
    let m_ = (l - 0.105_561_345_8 * a - 0.063_854_172_8 * b).powi(3);
    let s_ = (l - 0.089_484_177_5 * a - 1.291_485_548 * b).powi(3);
    Color::Rgb {
        r: encode(4.076_741_662_1 * l_ - 3.307_711_591_3 * m_ + 0.230_969_929_2 * s_),
        g: encode(-1.268_438_004_6 * l_ + 2.609_757_401_1 * m_ - 0.341_319_396_5 * s_),
        b: encode(-0.004_196_086_3 * l_ - 0.703_418_614_7 * m_ + 1.707_614_701 * s_),
    }
}

fn lab(color: Color) -> Option<[f64; 3]> {
    match color {
        Color::Rgb { r, g, b } => Some(oklab(r, g, b)),
        _ => None,
    }
}

/// A blend between two colours in OKLCH, taking the short way round the hue circle. At 16
/// colours or fewer a blend is the first colour, so gradients collapse to their token.
pub(crate) fn mix_at(depth: Depth, from: Color, to: Color, t: f64) -> Color {
    let (Some(a), Some(b)) = (lab(from), lab(to)) else {
        return from;
    };
    if depth <= Depth::Ansi16 {
        return from;
    }
    let t = t.clamp(0.0, 1.0);
    let polar = |[l, a, b]: [f64; 3]| (l, (a * a + b * b).sqrt(), b.atan2(a));
    let ((l1, c1, h1), (l2, c2, h2)) = (polar(a), polar(b));
    let mut turn = h2 - h1;
    if turn > std::f64::consts::PI {
        turn -= std::f64::consts::TAU;
    } else if turn < -std::f64::consts::PI {
        turn += std::f64::consts::TAU;
    }
    let (h1, turn) = if c1 < 0.02 {
        (h2, 0.0)
    } else if c2 < 0.02 {
        (h1, 0.0)
    } else {
        (h1, turn)
    };
    let (l, c, h) = (l1 + (l2 - l1) * t, c1 + (c2 - c1) * t, h1 + turn * t);
    from_oklab([l, c * h.cos(), c * h.sin()])
}

pub(crate) fn mix(from: Color, to: Color, t: f64) -> Color {
    mix_at(depth(), from, to, t)
}

/// One colour per cell, blending from the first to the last cell.
pub(crate) fn gradient(from: Color, to: Color, cells: usize) -> Vec<Color> {
    (0..cells)
        .map(|cell| {
            mix(
                from,
                to,
                cell as f64 / cells.saturating_sub(1).max(1) as f64,
            )
        })
        .collect()
}

/// A colour moved along OKLCH lightness: toward white for positive amounts, black for negative.
pub(crate) fn shade(color: Color, amount: f64) -> Color {
    let Some([l, a, b]) = lab(color) else {
        return color;
    };
    let l = if amount >= 0.0 {
        l + (1.0 - l) * amount
    } else {
        l * (1.0 + amount)
    };
    from_oklab([l, a, b])
}

/// The active theme's colour for a dark-space token, for colours derived after the theme pass.
pub(crate) fn token(app: &App, value: Color) -> Color {
    crate::theme::resolve(app, value)
}

pub(crate) fn light(app: &App) -> bool {
    crate::system::mode(app) == "light"
}

/// `motion.duration.step`: one cell of march per step.
pub(crate) const STEP_MS: u64 = 250;
/// `motion.duration.breathe`: one bright and one dim half per breath.
pub(crate) const BREATHE_MS: u64 = 15 * STEP_MS;
pub(crate) const SHIMMER_SWEEP_MS: u64 = 8 * STEP_MS;

pub(crate) fn step(time: u64) -> usize {
    (time / STEP_MS) as usize
}

pub(crate) fn sample(time: u64) -> u64 {
    time - time % STEP_MS
}

const SHIMMER_BAND: f64 = 6.0;

/// The working label's sweeping band over a theme-resolved colour: each cell's colour at `time`,
/// a 6-cell lighter band (darker in daylight) crossing the text once per sweep. A still label is
/// the base colour.
pub(crate) fn shimmer(app: &App, base: Color, cells: usize, time: Option<u64>) -> Vec<Color> {
    let Some(time) = time.filter(|_| depth() > Depth::Ansi16) else {
        return vec![base; cells];
    };
    let lit = shade(base, if light(app) { -0.35 } else { 0.25 });
    let span = cells as f64 + SHIMMER_BAND;
    let phase = (sample(time) % SHIMMER_SWEEP_MS) as f64 / SHIMMER_SWEEP_MS as f64;
    let centre = span * phase - SHIMMER_BAND / 2.0;
    (0..cells)
        .map(|cell| {
            let distance = (cell as f64 - centre).abs() / (SHIMMER_BAND / 2.0);
            let weight = (1.0 - distance).max(0.0);
            mix(base, lit, weight * weight * (3.0 - 2.0 * weight))
        })
        .collect()
}

/// The eight subagent hues: cobalt turned round the OKLCH circle in 45° steps at the lightness
/// and chroma of the theme's cobalt.
pub(crate) fn hue(app: &App, index: usize) -> Color {
    let cobalt = token(app, crate::chrome::INFO);
    let Some([l, a, b]) = lab(cobalt) else {
        return cobalt;
    };
    if depth() <= Depth::Ansi16 {
        return cobalt;
    }
    let chroma = (a * a + b * b).sqrt().min(0.15);
    let angle = b.atan2(a) + (index % 8) as f64 * std::f64::consts::FRAC_PI_4;
    from_oklab([l, chroma * angle.cos(), chroma * angle.sin()])
}

/// The hue index a child Session keeps on every view, from its ID.
pub(crate) fn hue_index(session: &str) -> usize {
    let hash = session
        .bytes()
        .fold(0xcbf2_9ce4_8422_2325u64, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x100_0000_01b3)
        });
    (hash % 8) as usize
}

pub(crate) fn hue_of(app: &App, session: &str) -> Color {
    hue(app, hue_index(session))
}

/// The cost counter's value `ease` ms after it changed from `from` to `to`.
pub(crate) fn eased(from: f64, to: f64, elapsed: u64) -> f64 {
    let t = (elapsed as f64 / EASE_MS as f64).clamp(0.0, 1.0);
    from + (to - from) * (1.0 - (1.0 - t).powi(3))
}

pub(crate) const EASE_MS: u64 = 2 * STEP_MS;

#[cfg(test)]
mod tests {
    use super::*;

    fn rgb(r: u8, g: u8, b: u8) -> Color {
        Color::Rgb { r, g, b }
    }

    #[test]
    fn the_tier_follows_no_color_colorterm_and_term() {
        assert_eq!(
            detect(true, Some("truecolor"), Some("xterm-256color")),
            Depth::None
        );
        assert_eq!(detect(false, Some("truecolor"), Some("xterm")), Depth::True);
        assert_eq!(detect(false, None, Some("tmux-256color")), Depth::Ansi256);
        assert_eq!(detect(false, None, Some("xterm")), Depth::Ansi16);
        assert_eq!(detect(false, None, Some("dumb")), Depth::None);
    }

    #[test]
    fn sixteen_colours_keep_each_token_in_its_role() {
        let roles = [
            (crate::chrome::INFO, 12),
            (crate::chrome::ERROR, 9),
            (crate::chrome::SUCCESS, 10),
            (crate::chrome::WARNING, 11),
            (crate::chrome::TEXT, 15),
            (crate::chrome::BACKGROUND, 0),
            (rgb(0x00, 0x4a, 0xc6), 4),
            (rgb(0x94, 0x37, 0x00), 1),
            (rgb(0x92, 0x40, 0x0e), 3),
        ];
        for (color, index) in roles {
            let Color::Rgb { r, g, b } = color else {
                unreachable!()
            };
            assert_eq!(ansi16(r, g, b), index, "{color:?}");
        }
    }

    #[test]
    fn two_hundred_fifty_six_colours_pick_the_nearest_cube_or_grey_step() {
        assert_eq!(ansi256(255, 255, 255), 231);
        assert_eq!(ansi256(0, 0, 0), 16);
        assert_eq!(ansi256(128, 128, 128), 244);
        assert_eq!(ansi256(130, 180, 255), 111);
    }

    #[test]
    fn gradients_blend_in_truecolour_and_collapse_to_the_token_at_sixteen_colours() {
        let (from, to) = (crate::chrome::ERROR, crate::chrome::WARNING);
        assert_eq!(mix_at(Depth::True, from, to, 0.0), from);
        assert_eq!(mix_at(Depth::True, from, to, 1.0), to);
        let middle = mix_at(Depth::True, from, to, 0.5);
        assert!(middle != from && middle != to);
        assert_eq!(mix_at(Depth::Ansi16, from, to, 0.5), from);
        assert_eq!(mix_at(Depth::None, from, to, 0.5), from);
    }

    #[test]
    fn counters_ease_to_their_value_within_the_ease_token() {
        assert_eq!(eased(0.0, 1.0, 0), 0.0);
        assert!(eased(0.0, 1.0, EASE_MS / 2) > 0.5);
        assert_eq!(eased(0.0, 1.0, EASE_MS), 1.0);
    }
}
