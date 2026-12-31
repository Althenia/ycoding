use crate::chrome;
use crate::style::{Color, ContentStyle};
use crate::terminal::{self, Frame};

pub(crate) const DEFAULT: &str = "ycoding";

pub(crate) fn names() -> impl Iterator<Item = &'static str> {
    THEMES.iter().map(|(name, _)| *name)
}

pub(crate) fn known(name: &str) -> bool {
    names().any(|item| item == name)
}

const fn color(value: u32) -> Color {
    Color::Rgb {
        r: (value >> 16) as u8,
        g: (value >> 8) as u8,
        b: value as u8,
    }
}

fn pairs(name: &str) -> Vec<(Color, Color)> {
    let Some((_, table)) = THEMES.iter().find(|(item, _)| *item == name) else {
        return Vec::new();
    };
    palette_pairs(table)
}

fn palette_pairs(table: &[(Color, u32)]) -> Vec<(Color, Color)> {
    let lookup = |role| {
        table
            .iter()
            .find(|(from, _)| *from == role)
            .map(|(_, value)| color(*value))
    };
    let mut result = Vec::with_capacity(table.len() * 2 + 24);
    result.extend(table.iter().map(|(from, to)| (*from, color(*to))));
    if let Some(sheet) = lookup(chrome::SHEET)
        && lookup(chrome::RAISED).is_none()
    {
        let lift = |ratio: u16| {
            let channel = |c: u8| c + ((255 - u16::from(c)) * ratio / 100) as u8;
            match sheet {
                Color::Rgb { r, g, b } => Color::Rgb {
                    r: channel(r),
                    g: channel(g),
                    b: channel(b),
                },
                other => other,
            }
        };
        result.push((chrome::RAISED, lift(6)));
        result.push((chrome::SELECTED, lift(12)));
    }
    for (role, parent) in [
        (chrome::PROMPT, chrome::SHEET),
        (chrome::PROMPT_LABEL, chrome::INFO),
        (chrome::PROMPT_TEXT, chrome::TEXT),
        (chrome::PROMPT_TIME, chrome::SUBDUED),
        (chrome::PROMPT_DOT, chrome::LABEL),
        (chrome::PROMPT_EDGE, chrome::INFO),
        (chrome::PROMPT_HOVER, chrome::RAISED),
        (chrome::PROMPT_SELECTED, chrome::SELECTED),
        (chrome::BODY, chrome::TEXT),
        (chrome::EDGE, chrome::BORDER),
        (chrome::ACTIVE, chrome::INFO),
        (chrome::ON_ACCENT, chrome::CHROME),
        (chrome::TRACE, chrome::SUCCESS),
        (chrome::SUN, chrome::ERROR),
        (chrome::TOOL, chrome::INFO),
        (chrome::NOTE, color(0x9d7cd8)),
        (chrome::BAR, chrome::INFO),
        (chrome::FUNCTION, chrome::INFO),
        (chrome::CODE, chrome::TEXT),
        (chrome::NOTE_TONE, chrome::BAND),
        (chrome::TOOL_TONE, chrome::BAND),
        (chrome::WARNING_TONE, chrome::BAND),
        (chrome::INFO_TONE, chrome::BAND),
        (chrome::NOTE_LINE, chrome::BORDER),
        (chrome::TOOL_LINE, chrome::BORDER),
        (chrome::FOCUS_EDGE, chrome::INFO),
        (chrome::SHADOW, chrome::BORDER),
        (chrome::SKY, chrome::BAND),
        (chrome::RIDGE, color(0x9d7cd8)),
        (chrome::PEAK, chrome::BORDER),
    ] {
        if lookup(role).is_none()
            && let Some(value) = lookup(parent)
        {
            result.push((role, value));
        }
    }
    let dim = |value| {
        crate::dialog::dim_by(
            ContentStyle {
                foreground_color: Some(value),
                ..Default::default()
            },
            150,
        )
        .foreground_color
        .unwrap_or(value)
    };
    for i in 0..result.len() {
        let (from, to) = result[i];
        result.push((dim(from), dim(to)));
    }
    result
}

fn syntax(name: &str, light: bool) -> [Color; 19] {
    let tables = if light { LIGHT_SYNTAX } else { SYNTAX };
    let table = tables
        .iter()
        .find(|(item, _)| *item == name)
        .or_else(|| tables.iter().find(|(item, _)| *item == DEFAULT))
        .map_or([0; 19], |(_, table)| *table);
    table.map(color)
}

pub(crate) const fn semantic(index: u8) -> Color {
    Color::AnsiValue(index)
}

pub(crate) fn semantic_style(mut style: ContentStyle) -> ContentStyle {
    if let Some(Color::AnsiValue(index @ 0..=18)) = style.foreground_color {
        style.underline_color = Some(semantic(index));
        style.foreground_color = Some(syntax(DEFAULT, false)[usize::from(index)]);
    }
    style
}

pub(crate) fn apply(frame: &mut Frame, name: &str) {
    let pairs = pairs(name);
    apply_pairs(frame, &pairs, syntax(name, false));
}

const ACCENTS: [(&str, u32, u32); 4] = [
    ("cyan", 0x6fd6f0, 0x006c87),
    ("violet", 0xbea6ff, 0x5f42b0),
    ("rose", 0xff8fab, 0xa8285a),
    ("orange", 0xffb86c, 0x8f4e00),
];

pub(crate) fn accent(frame: &mut Frame, chosen: &str, theme: &str, light: bool) {
    let Some((_, dark_value, light_value)) = ACCENTS.iter().find(|(name, ..)| *name == chosen)
    else {
        return;
    };
    if matches!(theme, "high-contrast" | "monochrome") {
        return;
    }
    let to = color(if light { *light_value } else { *dark_value });
    let success = crate::chrome::ACTIVE;
    let mut probe = Frame {
        width: 1,
        lines: vec![crate::chrome::line(
            vec![(crate::dialog::style(success, success, false), " ".into())],
            1,
            success,
        )],
        cursor: None,
    };
    if light {
        apply_light(&mut probe, theme);
    } else {
        apply(&mut probe, theme);
    }
    let from = probe.lines[0].spans[0].0.foreground_color;
    for line in &mut frame.lines {
        for (style, _) in &mut line.spans {
            if style.foreground_color == from {
                style.foreground_color = Some(to);
            }
            if style.background_color == from {
                style.background_color = Some(to);
            }
        }
    }
}

pub(crate) fn system_light(value: Option<&str>) -> bool {
    let Some(index) = value
        .and_then(|text| text.rsplit(';').next())
        .and_then(|text| text.parse::<u8>().ok())
    else {
        return false;
    };
    let (r, g, b) = match index {
        0..=15 => {
            const ANSI: [(u32, u32, u32); 16] = [
                (0, 0, 0),
                (128, 0, 0),
                (0, 128, 0),
                (128, 128, 0),
                (0, 0, 128),
                (128, 0, 128),
                (0, 128, 128),
                (192, 192, 192),
                (128, 128, 128),
                (255, 0, 0),
                (0, 255, 0),
                (255, 255, 0),
                (0, 0, 255),
                (255, 0, 255),
                (0, 255, 255),
                (255, 255, 255),
            ];
            ANSI[usize::from(index)]
        }
        16..=231 => {
            let n = u32::from(index - 16);
            let component = |v| if v == 0 { 0 } else { 55 + 40 * v };
            (component(n / 36), component(n / 6 % 6), component(n % 6))
        }
        _ => {
            let gray = 8 + 10 * u32::from(index - 232);
            (gray, gray, gray)
        }
    };
    299 * r + 587 * g + 114 * b > 127_500
}

/// The active theme's colour for a dark-space token, for colours derived after the theme pass.
pub(crate) fn resolve(app: &crate::session::App, value: Color) -> Color {
    let name = crate::history::theme(app);
    let pairs = if crate::system::mode(app) != "light" {
        pairs(name)
    } else if name == DEFAULT {
        palette_pairs(DAYLIGHT)
    } else if let Some((_, table)) = LIGHT_THEMES.iter().find(|(item, _)| *item == name) {
        palette_pairs(table)
    } else {
        pairs(name)
    };
    pairs
        .iter()
        .find(|(from, _)| *from == value)
        .map_or_else(|| value.dark(), |(_, to)| *to)
}

pub(crate) fn apply_light(frame: &mut Frame, name: &str) {
    if name != DEFAULT {
        if let Some((_, table)) = LIGHT_THEMES.iter().find(|(item, _)| *item == name) {
            apply_pairs(frame, &palette_pairs(table), syntax(name, true));
        } else {
            apply(frame, name);
        }
        return;
    }
    apply_pairs(frame, &palette_pairs(DAYLIGHT), syntax(name, true));
}

const DAYLIGHT: &[(Color, u32)] = &[
    (chrome::PROMPT, 0xedf3fb),
    (chrome::PROMPT_LABEL, 0x234e7c),
    (chrome::PROMPT_TEXT, 0x191927),
    (chrome::PROMPT_TIME, 0x455977),
    (chrome::PROMPT_DOT, 0x5a6d85),
    (chrome::PROMPT_EDGE, 0x416f9f),
    (chrome::PROMPT_HOVER, 0xe5ecf6),
    (chrome::PROMPT_SELECTED, 0xd7e5f7),
    (chrome::BODY, 0x313348),
    (chrome::EDGE, 0x8f94a9),
    (chrome::BACKGROUND, 0xf3f3f9),
    (chrome::CHROME, 0xfcfbff),
    (chrome::SHEET, 0xffffff),
    (chrome::SELECTED, 0xe4e4f2),
    (chrome::BORDER, 0xd9d9ea),
    (chrome::TEXT, 0x191927),
    (chrome::SUBDUED, 0x4d5065),
    (chrome::LABEL, 0x5a5d72),
    (chrome::ACTIVE, 0x06614a),
    (chrome::INFO, 0x2b5a84),
    (chrome::SUCCESS, 0x245c3e),
    (chrome::TOOL, 0x1f6059),
    (chrome::ERROR, 0x943700),
    (chrome::WARNING, 0x92400e),
    (chrome::BAD, 0xfceae4),
    (chrome::GOOD, 0xdff3ec),
    (chrome::BAND, 0xebebf5),
    (chrome::NOTE, 0x5d4384),
    (chrome::RAISED, 0xededf8),
    (chrome::TRACE, 0x077c60),
    (chrome::FUNCTION, 0x004ac6),
    (chrome::CODE, 0x1b1c19),
    (chrome::BAR, 0x2b5a84),
    (chrome::SHADOW, 0x7ca8cc),
    (chrome::NOTE_LINE, 0x9783ba),
    (chrome::NOTE_TONE, 0xeee8f5),
    (chrome::TOOL_LINE, 0x84aba8),
    (chrome::INFO_TONE, 0xe5edf4),
    (chrome::TOOL_TONE, 0xe1efec),
    (chrome::WARNING_TONE, 0xfbf1db),
    (chrome::FOCUS_EDGE, 0x4aa88c),
    (chrome::SUN, 0xc86234),
    (chrome::RIDGE, 0x8171ac),
    (chrome::PEAK, 0xa1a4d7),
    (chrome::SKY, 0xbdc7ea),
    (chrome::ON_ACCENT, 0xf3f3f9),
    (color(0x8f9bb4), 0x5a5d72),
    (color(0x9d7cd8), 0x5d4384),
    (color(0xf5a742), 0x92400e),
    (color(0x7fd88f), 0x245c3e),
    (color(0xfab283), 0x2b5a84),
    (color(0x56b6c2), 0x1f6059),
    (color(0xeeeeee), 0x191927),
    (color(0x808080), 0x5a5d72),
    (color(0x5d1805), 0xf3f3f9),
    (color(0xe5c07b), 0x92400e),
    (color(0xb35e64), 0x943700),
    (color(0xb48f4a), 0x92400e),
    (color(0x4fa884), 0x245c3e),
    (color(0x5d8ec2), 0x2b5a84),
    (color(0x828bb8), 0x5d4384),
    (color(0xb8db87), 0x245c3e),
    (color(0xe26a75), 0x943700),
    (color(0xe06c75), 0x943700),
];

const CONTRAST: &[(Color, u32)] = &[
    (chrome::PROMPT, 0x121725),
    (chrome::PROMPT_LABEL, 0xc4e1ff),
    (chrome::PROMPT_TEXT, 0xffffff),
    (chrome::PROMPT_TIME, 0xe0e6f5),
    (chrome::PROMPT_DOT, 0xadd4ff),
    (chrome::PROMPT_EDGE, 0xacd4ff),
    (chrome::PROMPT_HOVER, 0x1a2337),
    (chrome::PROMPT_SELECTED, 0x213853),
    (chrome::BODY, 0xffffff),
    (chrome::EDGE, 0xa0a4bd),
    (chrome::BACKGROUND, 0x000000),
    (chrome::CHROME, 0x08080b),
    (chrome::SHEET, 0x15151b),
    (chrome::SELECTED, 0x282735),
    (chrome::BORDER, 0x858698),
    (chrome::TEXT, 0xffffff),
    (chrome::SUBDUED, 0xffffff),
    (chrome::LABEL, 0xd8d9ed),
    (chrome::ACTIVE, 0x86ffd5),
    (chrome::INFO, 0xacd4ff),
    (chrome::SUCCESS, 0x70ffb0),
    (chrome::TOOL, 0xa3fff2),
    (chrome::ERROR, 0xffb4a1),
    (chrome::WARNING, 0xffdb82),
    (chrome::BAD, 0x400018),
    (chrome::GOOD, 0x003322),
    (chrome::BAND, 0x050509),
    (chrome::NOTE, 0xe2c7ff),
    (chrome::RAISED, 0x292933),
    (chrome::TRACE, 0x70ffb0),
    (chrome::FUNCTION, 0xb7cdff),
    (chrome::CODE, 0xffffff),
    (chrome::BAR, 0xa9d8ff),
    (chrome::SHADOW, 0x618cb5),
    (chrome::NOTE_LINE, 0x8872a8),
    (chrome::NOTE_TONE, 0x352c47),
    (chrome::TOOL_LINE, 0x4f8580),
    (chrome::INFO_TONE, 0x19283d),
    (chrome::TOOL_TONE, 0x142928),
    (chrome::WARNING_TONE, 0x322414),
    (chrome::FOCUS_EDGE, 0x5ae0a0),
    (chrome::SUN, 0xffad8f),
    (chrome::RIDGE, 0xa197de),
    (chrome::PEAK, 0x6963a4),
    (chrome::SKY, 0x282845),
    (chrome::ON_ACCENT, 0x000000),
    (color(0x8f9bb4), 0xd8d9ed),
    (color(0x9d7cd8), 0xe2c7ff),
    (color(0xf5a742), 0xffdb82),
    (color(0x7fd88f), 0x70ffb0),
    (color(0xfab283), 0xacd4ff),
    (color(0x56b6c2), 0xa3fff2),
    (color(0xeeeeee), 0xffffff),
    (color(0x808080), 0xd8d9ed),
    (color(0x5d1805), 0x000000),
    (color(0xe5c07b), 0xffdb82),
    (color(0xb35e64), 0xffb4a1),
    (color(0xb48f4a), 0xffdb82),
    (color(0x4fa884), 0x70ffb0),
    (color(0x5d8ec2), 0xacd4ff),
    (color(0x828bb8), 0xe2c7ff),
    (color(0xb8db87), 0x70ffb0),
    (color(0xe26a75), 0xffb4a1),
    (color(0xe06c75), 0xffb4a1),
];

const MONOCHROME: &[(Color, u32)] = &[
    (chrome::PROMPT, 0x242424),
    (chrome::PROMPT_LABEL, 0xffffff),
    (chrome::PROMPT_TEXT, 0xffffff),
    (chrome::PROMPT_TIME, 0xeeeeee),
    (chrome::PROMPT_DOT, 0xbcbcbc),
    (chrome::PROMPT_EDGE, 0xeeeeee),
    (chrome::PROMPT_HOVER, 0x323232),
    (chrome::PROMPT_SELECTED, 0x383838),
    (chrome::BODY, 0xeeeeee),
    (chrome::EDGE, 0x858585),
    (chrome::BACKGROUND, 0x111111),
    (chrome::CHROME, 0x191919),
    (chrome::SHEET, 0x242424),
    (chrome::SELECTED, 0x383838),
    (chrome::BORDER, 0x656565),
    (chrome::TEXT, 0xffffff),
    (chrome::SUBDUED, 0xeeeeee),
    (chrome::LABEL, 0xbcbcbc),
    (chrome::ACTIVE, 0xffffff),
    (chrome::INFO, 0xf6f6f6),
    (chrome::SUCCESS, 0xffffff),
    (chrome::TOOL, 0xfafafa),
    (chrome::ERROR, 0xffffff),
    (chrome::WARNING, 0xeeeeee),
    (chrome::BAD, 0x252525),
    (chrome::GOOD, 0x282828),
    (chrome::BAND, 0x000000),
    (chrome::NOTE, 0xf0f0f0),
    (chrome::RAISED, 0x323232),
    (chrome::TRACE, 0xffffff),
    (chrome::FUNCTION, 0xf2f2f2),
    (chrome::CODE, 0xffffff),
    (chrome::BAR, 0xdddddd),
    (chrome::SHADOW, 0x626262),
    (chrome::NOTE_LINE, 0x747474),
    (chrome::NOTE_TONE, 0x262626),
    (chrome::TOOL_LINE, 0x777777),
    (chrome::INFO_TONE, 0x282828),
    (chrome::TOOL_TONE, 0x282828),
    (chrome::WARNING_TONE, 0x282828),
    (chrome::FOCUS_EDGE, 0x777777),
    (chrome::SUN, 0xeeeeee),
    (chrome::RIDGE, 0x999999),
    (chrome::PEAK, 0x777777),
    (chrome::SKY, 0x414141),
    (chrome::ON_ACCENT, 0x111111),
    (color(0x8f9bb4), 0xbcbcbc),
    (color(0x9d7cd8), 0xf0f0f0),
    (color(0xf5a742), 0xeeeeee),
    (color(0x7fd88f), 0xffffff),
    (color(0xfab283), 0xf6f6f6),
    (color(0x56b6c2), 0xfafafa),
    (color(0xeeeeee), 0xffffff),
    (color(0x808080), 0xbcbcbc),
    (color(0x5d1805), 0x111111),
    (color(0xe5c07b), 0xeeeeee),
    (color(0xb35e64), 0xffffff),
    (color(0xb48f4a), 0xeeeeee),
    (color(0x4fa884), 0xffffff),
    (color(0x5d8ec2), 0xf6f6f6),
    (color(0x828bb8), 0xf0f0f0),
    (color(0xb8db87), 0xffffff),
    (color(0xe26a75), 0xffffff),
    (color(0xe06c75), 0xffffff),
];

#[cfg(test)]
pub(crate) fn daylight(value: Color) -> Color {
    DAYLIGHT
        .iter()
        .find(|(from, _)| *from == value)
        .map_or(value, |(_, to)| color(*to))
}

fn apply_pairs(frame: &mut Frame, pairs: &[(Color, Color)], syntax: [Color; 19]) {
    let swap = |value: Option<Color>| {
        value.map(|value| {
            pairs
                .iter()
                .find(|(from, _)| *from == value)
                .map_or_else(|| value.dark(), |(_, to)| *to)
        })
    };
    let action_inks = [
        (crate::dialog::FOCUSED_TEXT, crate::dialog::FOCUSED),
        (crate::chrome::DESTRUCTIVE_TEXT, crate::chrome::ERROR),
    ]
    .map(|(ink, fill)| {
        let resolved_ink = swap(Some(ink)).unwrap_or(ink);
        let resolved_fill = swap(Some(fill)).unwrap_or(fill);
        (
            (Some(ink), Some(fill)),
            readable_ink(resolved_ink, resolved_fill),
        )
    });
    let speed_inks = [
        (crate::chrome::FAST, color(0x1f61a6)),
        (crate::chrome::ULTRAFAST, color(0x6d39b4)),
    ];
    let width = frame.width;
    for line in &mut frame.lines {
        let mut spans: Vec<(ContentStyle, String)> = Vec::new();
        let mut prior = None;
        terminal::visit_cells(line, width, |_, mut style, text| {
            if text.is_empty() {
                return;
            }
            if prior == Some(style)
                && let Some((_, run)) = spans.last_mut()
            {
                run.push_str(text);
                return;
            }
            prior = Some(style);
            if let Some(Color::AnsiValue(index @ 0..=18)) = style.underline_color {
                style.foreground_color = Some(syntax[usize::from(index)]);
                style.underline_color = None;
            } else if let Some((_, ink)) = action_inks
                .iter()
                .find(|(pair, _)| *pair == (style.foreground_color, style.background_color))
            {
                style.foreground_color = Some(*ink);
            } else if let Some((bright, deep)) = speed_inks
                .iter()
                .find(|(bright, _)| style.foreground_color == Some(*bright))
            {
                let fill = swap(style.background_color).unwrap_or(crate::chrome::CHROME);
                style.foreground_color = Some(if readable_ink(*bright, fill) == *bright {
                    *bright
                } else {
                    readable_ink(*deep, fill)
                });
            } else {
                style.foreground_color = swap(style.foreground_color);
            }
            style.background_color = swap(style.background_color);
            match spans.last_mut() {
                Some((last, value)) if *last == style => value.push_str(text),
                _ => spans.push((style, text.to_owned())),
            }
        });
        line.text = spans.iter().map(|(_, text)| text.as_str()).collect();
        line.spans = spans;
    }
}

fn readable_ink(ink: Color, fill: Color) -> Color {
    let luminance = |color| {
        let Color::Rgb { r, g, b } = color else {
            return None;
        };
        let linear = |channel| {
            let channel = f64::from(channel) / 255.0;
            if channel <= 0.04045 {
                channel / 12.92
            } else {
                ((channel + 0.055) / 1.055).powf(2.4)
            }
        };
        Some(0.2126 * linear(r) + 0.7152 * linear(g) + 0.0722 * linear(b))
    };
    let (Some(ink_luma), Some(fill_luma)) = (luminance(ink), luminance(fill)) else {
        return ink;
    };
    let ink_luma = ink_luma + 0.05;
    let fill_luma = fill_luma + 0.05;
    if ink_luma.max(fill_luma) / ink_luma.min(fill_luma) >= 4.5 {
        return ink;
    }
    if fill_luma / 0.05 >= 1.05 / fill_luma {
        color(0x000000)
    } else {
        color(0xffffff)
    }
}

const LIGHT_THEMES: &[(&str, &[(Color, u32)])] = &[
    (
        "carbonfox",
        &[
            (chrome::TEXT, 0x161616),
            (chrome::BACKGROUND, 0xffffff),
            (chrome::SUBDUED, 0x6f6f6f),
            (chrome::CHROME, 0xffffff),
            (chrome::SHEET, 0xf4f4f4),
            (chrome::BAND, 0xf4f4f4),
            (chrome::BORDER, 0xdcdcdc),
            (color(0x8f9bb4), 0x6f6f6f),
            (chrome::LABEL, 0x6f6f6f),
            (chrome::SUCCESS, 0x198038),
            (chrome::ERROR, 0x9f1853),
            (chrome::WARNING, 0x007d79),
            (chrome::INFO, 0x0043ce),
            (color(0x9d7cd8), 0x0043ce),
            (color(0xf5a742), 0x000000),
            (color(0x7fd88f), 0x198038),
            (color(0xfab283), 0x0043ce),
            (color(0x56b6c2), 0x0072c3),
            (color(0xeeeeee), 0x161616),
            (color(0x808080), 0xdcdcdc),
            (chrome::GOOD, 0xdefbe6),
            (chrome::BAD, 0xfff1f1),
            (color(0x5d1805), 0xffffff),
            (color(0xe5c07b), 0x6929c4),
            (color(0xb35e64), 0x9f1853),
            (color(0xb48f4a), 0x007d79),
            (color(0x4fa884), 0x198038),
            (color(0x5d8ec2), 0x0043ce),
            (color(0x828bb8), 0x0043ce),
            (color(0xb8db87), 0x198038),
            (color(0xe26a75), 0x9f1853),
            (color(0xe06c75), 0x161616),
        ],
    ),
    (
        "catppuccin",
        &[
            (chrome::TEXT, 0x4c4f69),
            (chrome::BACKGROUND, 0xeff1f5),
            (chrome::SUBDUED, 0x7c7f93),
            (chrome::CHROME, 0xeff1f5),
            (chrome::SHEET, 0xe6e9ef),
            (chrome::BAND, 0xdce0e8),
            (chrome::BORDER, 0xccd0da),
            (color(0x8f9bb4), 0x7c7f93),
            (chrome::LABEL, 0x7c7f93),
            (chrome::SUCCESS, 0x40a02b),
            (chrome::ERROR, 0xd20f39),
            (chrome::WARNING, 0xdf8e1d),
            (chrome::INFO, 0x179299),
            (color(0x9d7cd8), 0x8839ef),
            (color(0xf5a742), 0xfe640b),
            (color(0x7fd88f), 0x40a02b),
            (color(0xfab283), 0x1e66f5),
            (color(0x56b6c2), 0x04a5e5),
            (color(0xeeeeee), 0x4c4f69),
            (color(0x808080), 0x6c6f85),
            (chrome::GOOD, 0xc9e3cb),
            (chrome::BAD, 0xe9d3d6),
            (color(0x5d1805), 0xeff1f5),
            (color(0xe5c07b), 0xdf8e1d),
            (color(0xb35e64), 0xd20f39),
            (color(0xb48f4a), 0xdf8e1d),
            (color(0x4fa884), 0x40a02b),
            (color(0x5d8ec2), 0x179299),
            (color(0x828bb8), 0xfe640b),
            (color(0xb8db87), 0x40a02b),
            (color(0xe26a75), 0xd20f39),
            (color(0xe06c75), 0xd20f39),
        ],
    ),
    (
        "cobalt2",
        &[
            (chrome::TEXT, 0x193549),
            (chrome::BACKGROUND, 0xffffff),
            (chrome::SUBDUED, 0x5c6b7d),
            (chrome::CHROME, 0xffffff),
            (chrome::SHEET, 0xf5f7fa),
            (chrome::BAND, 0xe8ecf1),
            (chrome::BORDER, 0xd3dae3),
            (color(0x8f9bb4), 0x5c6b7d),
            (chrome::LABEL, 0x5c6b7d),
            (chrome::SUCCESS, 0x4caf50),
            (chrome::ERROR, 0xe91e63),
            (chrome::WARNING, 0xff9800),
            (chrome::INFO, 0xff5722),
            (color(0x9d7cd8), 0xff9800),
            (color(0xf5a742), 0xe91e63),
            (color(0x7fd88f), 0x4caf50),
            (color(0xfab283), 0x0066cc),
            (color(0x56b6c2), 0x00acc1),
            (color(0xeeeeee), 0x193549),
            (color(0x808080), 0xd3dae3),
            (chrome::GOOD, 0xe8f5e9),
            (chrome::BAD, 0xffebee),
            (color(0x5d1805), 0xffffff),
            (color(0xe5c07b), 0xff5722),
            (color(0xb35e64), 0xe91e63),
            (color(0xb48f4a), 0xff9800),
            (color(0x4fa884), 0x4caf50),
            (color(0x5d8ec2), 0xff5722),
            (color(0x828bb8), 0x00acc1),
            (color(0xb8db87), 0x4caf50),
            (color(0xe26a75), 0xe91e63),
            (color(0xe06c75), 0x193549),
        ],
    ),
    (
        "cursor",
        &[
            (chrome::TEXT, 0x141414),
            (chrome::BACKGROUND, 0xfcfcfc),
            (chrome::SUBDUED, 0x141414),
            (chrome::CHROME, 0xfcfcfc),
            (chrome::SHEET, 0xf3f3f3),
            (chrome::BAND, 0xededed),
            (chrome::BORDER, 0x141414),
            (color(0x8f9bb4), 0x141414),
            (chrome::LABEL, 0x141414),
            (chrome::SUCCESS, 0x1f8a65),
            (chrome::ERROR, 0xcf2d56),
            (chrome::WARNING, 0xdb704b),
            (chrome::INFO, 0x3c7cab),
            (color(0x9d7cd8), 0x206595),
            (color(0xf5a742), 0x141414),
            (color(0x7fd88f), 0x1f8a65),
            (color(0xfab283), 0x206595),
            (color(0x56b6c2), 0x141414),
            (color(0xeeeeee), 0x141414),
            (color(0x808080), 0x141414),
            (chrome::GOOD, 0x1f8a65),
            (chrome::BAD, 0xcf2d56),
            (color(0x5d1805), 0xfcfcfc),
            (color(0xe5c07b), 0x141414),
            (color(0xb35e64), 0xcf2d56),
            (color(0xb48f4a), 0xdb704b),
            (color(0x4fa884), 0x1f8a65),
            (color(0x5d8ec2), 0x3c7cab),
            (color(0x828bb8), 0x141414),
            (color(0xb8db87), 0x55a583),
            (color(0xe26a75), 0xe75e78),
            (color(0xe06c75), 0x141414),
        ],
    ),
    (
        "dracula",
        &[
            (chrome::TEXT, 0x282a36),
            (chrome::BACKGROUND, 0xf8f8f2),
            (chrome::SUBDUED, 0x6272a4),
            (chrome::CHROME, 0xf8f8f2),
            (chrome::SHEET, 0xe8e8e2),
            (chrome::BAND, 0xd8d8d2),
            (chrome::BORDER, 0xc8c8c2),
            (color(0x8f9bb4), 0x6272a4),
            (chrome::LABEL, 0x6272a4),
            (chrome::SUCCESS, 0x50fa7b),
            (chrome::ERROR, 0xff5555),
            (chrome::WARNING, 0xf1fa8c),
            (chrome::INFO, 0xffb86c),
            (color(0x9d7cd8), 0xbd93f9),
            (color(0xf5a742), 0xffb86c),
            (color(0x7fd88f), 0x50fa7b),
            (color(0xfab283), 0x8be9fd),
            (color(0x56b6c2), 0xff79c6),
            (color(0xeeeeee), 0x282a36),
            (color(0x808080), 0x6272a4),
            (chrome::GOOD, 0xe0ffe0),
            (chrome::BAD, 0xffe0e0),
            (color(0x5d1805), 0xf8f8f2),
            (color(0xe5c07b), 0xf1fa8c),
            (color(0xb35e64), 0xff5555),
            (color(0xb48f4a), 0xf1fa8c),
            (color(0x4fa884), 0x50fa7b),
            (color(0x5d8ec2), 0xffb86c),
            (color(0x828bb8), 0x6272a4),
            (color(0xb8db87), 0x50fa7b),
            (color(0xe26a75), 0xff5555),
            (color(0xe06c75), 0x282a36),
        ],
    ),
    (
        "everforest",
        &[
            (chrome::TEXT, 0x5c6a72),
            (chrome::BACKGROUND, 0xfdf6e3),
            (chrome::SUBDUED, 0xa6b0a0),
            (chrome::CHROME, 0xfdf6e3),
            (chrome::SHEET, 0xefebd4),
            (chrome::BAND, 0xf4f0d9),
            (chrome::BORDER, 0x939f91),
            (color(0x8f9bb4), 0xa6b0a0),
            (chrome::LABEL, 0xa6b0a0),
            (chrome::SUCCESS, 0x8da101),
            (chrome::ERROR, 0xf85552),
            (chrome::WARNING, 0xf57d26),
            (chrome::INFO, 0x35a77c),
            (color(0x9d7cd8), 0xdf69ba),
            (color(0xf5a742), 0xf57d26),
            (color(0x7fd88f), 0x8da101),
            (color(0xfab283), 0x8da101),
            (color(0x56b6c2), 0x35a77c),
            (color(0xeeeeee), 0x5c6a72),
            (color(0x808080), 0xa6b0a0),
            (chrome::GOOD, 0xc5d5c5),
            (chrome::BAD, 0xe7c8cb),
            (color(0x5d1805), 0xfdf6e3),
            (color(0xe5c07b), 0xdfa000),
            (color(0xb35e64), 0xf85552),
            (color(0xb48f4a), 0xf57d26),
            (color(0x4fa884), 0x8da101),
            (color(0x5d8ec2), 0x35a77c),
            (color(0x828bb8), 0x7086b5),
            (color(0xb8db87), 0x4db380),
            (color(0xe26a75), 0xf52a65),
            (color(0xe06c75), 0xf85552),
        ],
    ),
    (
        "flexoki",
        &[
            (chrome::TEXT, 0x100f0f),
            (chrome::BACKGROUND, 0xfffcf0),
            (chrome::SUBDUED, 0x6f6e69),
            (chrome::CHROME, 0xfffcf0),
            (chrome::SHEET, 0xf2f0e5),
            (chrome::BAND, 0xe6e4d9),
            (chrome::BORDER, 0xb7b5ac),
            (color(0x8f9bb4), 0x6f6e69),
            (chrome::LABEL, 0x6f6e69),
            (chrome::SUCCESS, 0x66800b),
            (chrome::ERROR, 0xaf3029),
            (chrome::WARNING, 0xbc5215),
            (chrome::INFO, 0x24837b),
            (color(0x9d7cd8), 0x5e409d),
            (color(0xf5a742), 0xbc5215),
            (color(0x7fd88f), 0x24837b),
            (color(0xfab283), 0x205ea6),
            (color(0x56b6c2), 0x24837b),
            (color(0xeeeeee), 0x100f0f),
            (color(0x808080), 0x6f6e69),
            (chrome::GOOD, 0xc5d5c5),
            (chrome::BAD, 0xe7c8cb),
            (color(0x5d1805), 0xfffcf0),
            (color(0xe5c07b), 0xad8301),
            (color(0xb35e64), 0xaf3029),
            (color(0xb48f4a), 0xbc5215),
            (color(0x4fa884), 0x66800b),
            (color(0x5d8ec2), 0x24837b),
            (color(0x828bb8), 0x205ea6),
            (color(0xb8db87), 0x66800b),
            (color(0xe26a75), 0xaf3029),
            (color(0xe06c75), 0x205ea6),
        ],
    ),
    (
        "github",
        &[
            (chrome::TEXT, 0x24292f),
            (chrome::BACKGROUND, 0xffffff),
            (chrome::SUBDUED, 0x57606a),
            (chrome::CHROME, 0xffffff),
            (chrome::SHEET, 0xf6f8fa),
            (chrome::BAND, 0xf0f3f6),
            (chrome::BORDER, 0xd0d7de),
            (color(0x8f9bb4), 0x57606a),
            (chrome::LABEL, 0x57606a),
            (chrome::SUCCESS, 0x1a7f37),
            (chrome::ERROR, 0xcf222e),
            (chrome::WARNING, 0x9a6700),
            (chrome::INFO, 0xbc4c00),
            (color(0x9d7cd8), 0x0969da),
            (color(0xf5a742), 0xbc4c00),
            (color(0x7fd88f), 0xbf3989),
            (color(0xfab283), 0x0969da),
            (color(0x56b6c2), 0x1b7c83),
            (color(0xeeeeee), 0x24292f),
            (color(0x808080), 0xd0d7de),
            (chrome::GOOD, 0xdafbe1),
            (chrome::BAD, 0xffebe9),
            (color(0x5d1805), 0xffffff),
            (color(0xe5c07b), 0x9a6700),
            (color(0xb35e64), 0xcf222e),
            (color(0xb48f4a), 0x9a6700),
            (color(0x4fa884), 0x1a7f37),
            (color(0x5d8ec2), 0xbc4c00),
            (color(0x828bb8), 0x0969da),
            (color(0xb8db87), 0x1a7f37),
            (color(0xe26a75), 0xcf222e),
            (color(0xe06c75), 0xbc4c00),
        ],
    ),
    (
        "gruvbox",
        &[
            (chrome::TEXT, 0x3c3836),
            (chrome::BACKGROUND, 0xfbf1c7),
            (chrome::SUBDUED, 0x7c6f64),
            (chrome::CHROME, 0xfbf1c7),
            (chrome::SHEET, 0xebdbb2),
            (chrome::BAND, 0xd5c4a1),
            (chrome::BORDER, 0xbdae93),
            (color(0x8f9bb4), 0x7c6f64),
            (chrome::LABEL, 0x7c6f64),
            (chrome::SUCCESS, 0x79740e),
            (chrome::ERROR, 0x9d0006),
            (chrome::WARNING, 0xaf3a03),
            (chrome::INFO, 0xb57614),
            (color(0x9d7cd8), 0x076678),
            (color(0xf5a742), 0xaf3a03),
            (color(0x7fd88f), 0xb57614),
            (color(0xfab283), 0x427b58),
            (color(0x56b6c2), 0x79740e),
            (color(0xeeeeee), 0x3c3836),
            (color(0x808080), 0x7c6f64),
            (chrome::GOOD, 0xcec99e),
            (chrome::BAD, 0xd3bdb9),
            (color(0x5d1805), 0xfbf1c7),
            (color(0xe5c07b), 0x8f3f71),
            (color(0xb35e64), 0x9d0006),
            (color(0xb48f4a), 0xaf3a03),
            (color(0x4fa884), 0x79740e),
            (color(0x5d8ec2), 0xb57614),
            (color(0x828bb8), 0x427b58),
            (color(0xb8db87), 0x79740e),
            (color(0xe26a75), 0x9d0006),
            (color(0xe06c75), 0x076678),
        ],
    ),
    ("high-contrast", CONTRAST),
    (
        "kanagawa",
        &[
            (chrome::TEXT, 0x54433a),
            (chrome::BACKGROUND, 0xf2e9de),
            (chrome::SUBDUED, 0x9e9389),
            (chrome::CHROME, 0xf2e9de),
            (chrome::SHEET, 0xeae4d7),
            (chrome::BAND, 0xe3dcd2),
            (chrome::BORDER, 0xd4cbbf),
            (color(0x8f9bb4), 0x9e9389),
            (chrome::LABEL, 0x9e9389),
            (chrome::SUCCESS, 0x98bb6c),
            (chrome::ERROR, 0xe82424),
            (chrome::WARNING, 0xd7a657),
            (chrome::INFO, 0x76946a),
            (color(0x9d7cd8), 0x957fb8),
            (color(0xf5a742), 0xd7a657),
            (color(0x7fd88f), 0x98bb6c),
            (color(0xfab283), 0x2d4f67),
            (color(0x56b6c2), 0x76946a),
            (color(0xeeeeee), 0x54433a),
            (color(0x808080), 0x9e9389),
            (chrome::GOOD, 0xdde8d6),
            (chrome::BAD, 0xf2dada),
            (color(0x5d1805), 0xf2e9de),
            (color(0xe5c07b), 0xc38d9d),
            (color(0xb35e64), 0xe82424),
            (color(0xb48f4a), 0xd7a657),
            (color(0x4fa884), 0x98bb6c),
            (color(0x5d8ec2), 0x76946a),
            (color(0x828bb8), 0x2d4f67),
            (color(0xb8db87), 0x89af5b),
            (color(0xe26a75), 0xd61f1f),
            (color(0xe06c75), 0x54433a),
        ],
    ),
    (
        "lucent-orng",
        &[
            (chrome::TEXT, 0x1a1a1a),
            (chrome::BACKGROUND, 0x000000),
            (chrome::SUBDUED, 0x8a8a8a),
            (chrome::CHROME, 0x000000),
            (chrome::SHEET, 0x000000),
            (chrome::BAND, 0x000000),
            (chrome::BORDER, 0xec5b2b),
            (color(0x8f9bb4), 0x8a8a8a),
            (chrome::LABEL, 0x8a8a8a),
            (chrome::SUCCESS, 0x0062d1),
            (chrome::ERROR, 0xd1383d),
            (chrome::WARNING, 0xec5b2b),
            (chrome::INFO, 0x318795),
            (color(0x9d7cd8), 0xec5b2b),
            (color(0xf5a742), 0xec5b2b),
            (color(0x7fd88f), 0x0062d1),
            (color(0xfab283), 0xec5b2b),
            (color(0x56b6c2), 0x318795),
            (color(0xeeeeee), 0x1a1a1a),
            (color(0x808080), 0x8a8a8a),
            (chrome::GOOD, 0x000000),
            (chrome::BAD, 0x000000),
            (color(0x5d1805), 0xffffff),
            (color(0xe5c07b), 0xb0851f),
            (color(0xb35e64), 0xd1383d),
            (color(0xb48f4a), 0xec5b2b),
            (color(0x4fa884), 0x0062d1),
            (color(0x5d8ec2), 0x318795),
            (color(0x828bb8), 0x7086b5),
            (color(0xb8db87), 0x0062d1),
            (color(0xe26a75), 0xf52a65),
            (color(0xe06c75), 0xd1383d),
        ],
    ),
    (
        "material",
        &[
            (chrome::TEXT, 0x263238),
            (chrome::BACKGROUND, 0xfafafa),
            (chrome::SUBDUED, 0x90a4ae),
            (chrome::CHROME, 0xfafafa),
            (chrome::SHEET, 0xf5f5f5),
            (chrome::BAND, 0xe7e7e8),
            (chrome::BORDER, 0xe0e0e0),
            (color(0x8f9bb4), 0x90a4ae),
            (chrome::LABEL, 0x90a4ae),
            (chrome::SUCCESS, 0x91b859),
            (chrome::ERROR, 0xe53935),
            (chrome::WARNING, 0xffb300),
            (chrome::INFO, 0xf4511e),
            (color(0x9d7cd8), 0x6182b8),
            (color(0xf5a742), 0xf4511e),
            (color(0x7fd88f), 0x91b859),
            (color(0xfab283), 0x39adb5),
            (color(0x56b6c2), 0x7c4dff),
            (color(0xeeeeee), 0x263238),
            (color(0x808080), 0xe0e0e0),
            (chrome::GOOD, 0xe8f5e9),
            (chrome::BAD, 0xffebee),
            (color(0x5d1805), 0xfafafa),
            (color(0xe5c07b), 0xffb300),
            (color(0xb35e64), 0xe53935),
            (color(0xb48f4a), 0xffb300),
            (color(0x4fa884), 0x91b859),
            (color(0x5d8ec2), 0xf4511e),
            (color(0x828bb8), 0x39adb5),
            (color(0xb8db87), 0x91b859),
            (color(0xe26a75), 0xe53935),
            (color(0xe06c75), 0x263238),
        ],
    ),
    (
        "matrix",
        &[
            (chrome::TEXT, 0x203022),
            (chrome::BACKGROUND, 0xeef3ea),
            (chrome::SUBDUED, 0x748476),
            (chrome::CHROME, 0xeef3ea),
            (chrome::SHEET, 0xe4ebe1),
            (chrome::BAND, 0xdae1d7),
            (chrome::BORDER, 0x748476),
            (color(0x8f9bb4), 0x748476),
            (chrome::LABEL, 0x748476),
            (chrome::SUCCESS, 0x1cc24b),
            (chrome::ERROR, 0xff4b4b),
            (chrome::WARNING, 0xe6ff57),
            (chrome::INFO, 0x30b3ff),
            (color(0x9d7cd8), 0x24f6d9),
            (color(0xf5a742), 0xe6ff57),
            (color(0x7fd88f), 0x1cc24b),
            (color(0xfab283), 0x30b3ff),
            (color(0x56b6c2), 0x24f6d9),
            (color(0xeeeeee), 0x203022),
            (color(0x808080), 0x748476),
            (chrome::GOOD, 0xd6e7d2),
            (chrome::BAD, 0xf2d2d2),
            (color(0x5d1805), 0xeef3ea),
            (color(0xe5c07b), 0xffa83d),
            (color(0xb35e64), 0xff4b4b),
            (color(0xb48f4a), 0xe6ff57),
            (color(0x4fa884), 0x1cc24b),
            (color(0x5d8ec2), 0x30b3ff),
            (color(0x828bb8), 0x30b3ff),
            (color(0xb8db87), 0x5dac7e),
            (color(0xe26a75), 0xd53a3a),
            (color(0xe06c75), 0x203022),
        ],
    ),
    (
        "mercury",
        &[
            (chrome::TEXT, 0x363644),
            (chrome::BACKGROUND, 0xffffff),
            (chrome::SUBDUED, 0x70707d),
            (chrome::CHROME, 0xffffff),
            (chrome::SHEET, 0xfbfcfd),
            (chrome::BAND, 0xf4f5f9),
            (chrome::BORDER, 0x707393),
            (color(0x8f9bb4), 0x70707d),
            (chrome::LABEL, 0x70707d),
            (chrome::SUCCESS, 0x036e43),
            (chrome::ERROR, 0xb0175f),
            (chrome::WARNING, 0xa44200),
            (chrome::INFO, 0x007f95),
            (color(0x9d7cd8), 0x1e1e2a),
            (color(0xf5a742), 0x1e1e2a),
            (color(0x7fd88f), 0x036e43),
            (color(0xfab283), 0x465bd1),
            (color(0x56b6c2), 0x5266eb),
            (color(0xeeeeee), 0x363644),
            (color(0x808080), 0x707393),
            (chrome::GOOD, 0x188554),
            (chrome::BAD, 0xd03275),
            (color(0x5d1805), 0xffffff),
            (color(0xe5c07b), 0xa44200),
            (color(0xb35e64), 0xb0175f),
            (color(0xb48f4a), 0xa44200),
            (color(0x4fa884), 0x036e43),
            (color(0x5d8ec2), 0x007f95),
            (color(0x828bb8), 0x70707d),
            (color(0xb8db87), 0x036e43),
            (color(0xe26a75), 0xb0175f),
            (color(0xe06c75), 0x007f95),
        ],
    ),
    ("monochrome", MONOCHROME),
    (
        "monokai",
        &[
            (chrome::TEXT, 0x272822),
            (chrome::BACKGROUND, 0xfafafa),
            (chrome::SUBDUED, 0x75715e),
            (chrome::CHROME, 0xfafafa),
            (chrome::SHEET, 0xf0f0f0),
            (chrome::BAND, 0xe0e0e0),
            (chrome::BORDER, 0xd0d0d0),
            (color(0x8f9bb4), 0x75715e),
            (chrome::LABEL, 0x75715e),
            (chrome::SUCCESS, 0xa6e22e),
            (chrome::ERROR, 0xf92672),
            (chrome::WARNING, 0xfd971f),
            (chrome::INFO, 0xfd971f),
            (color(0x9d7cd8), 0xf92672),
            (color(0xf5a742), 0xfd971f),
            (color(0x7fd88f), 0xa6e22e),
            (color(0xfab283), 0x66d9ef),
            (color(0x56b6c2), 0xae81ff),
            (color(0xeeeeee), 0x272822),
            (color(0x808080), 0x75715e),
            (chrome::GOOD, 0xe0ffe0),
            (chrome::BAD, 0xffe0e0),
            (color(0x5d1805), 0xfafafa),
            (color(0xe5c07b), 0xfd971f),
            (color(0xb35e64), 0xf92672),
            (color(0xb48f4a), 0xfd971f),
            (color(0x4fa884), 0xa6e22e),
            (color(0x5d8ec2), 0xfd971f),
            (color(0x828bb8), 0x75715e),
            (color(0xb8db87), 0xa6e22e),
            (color(0xe26a75), 0xf92672),
            (color(0xe06c75), 0x272822),
        ],
    ),
    (
        "nord",
        &[
            (chrome::TEXT, 0x2e3440),
            (chrome::BACKGROUND, 0xeceff4),
            (chrome::SUBDUED, 0x3b4252),
            (chrome::CHROME, 0xeceff4),
            (chrome::SHEET, 0xe5e9f0),
            (chrome::BAND, 0xd8dee9),
            (chrome::BORDER, 0x4c566a),
            (color(0x8f9bb4), 0x3b4252),
            (chrome::LABEL, 0x3b4252),
            (chrome::SUCCESS, 0xa3be8c),
            (chrome::ERROR, 0xbf616a),
            (chrome::WARNING, 0xd08770),
            (chrome::INFO, 0x5e81ac),
            (color(0x9d7cd8), 0x5e81ac),
            (color(0xf5a742), 0xebcb8b),
            (color(0x7fd88f), 0xa3be8c),
            (color(0xfab283), 0x81a1c1),
            (color(0x56b6c2), 0x8fbcbb),
            (color(0xeeeeee), 0x2e3440),
            (color(0x808080), 0x4c566a),
            (chrome::GOOD, 0xe5e9f0),
            (chrome::BAD, 0xe5e9f0),
            (color(0x5d1805), 0xeceff4),
            (color(0xe5c07b), 0xd08770),
            (color(0xb35e64), 0xbf616a),
            (color(0xb48f4a), 0xd08770),
            (color(0x4fa884), 0xa3be8c),
            (color(0x5d8ec2), 0x5e81ac),
            (color(0x828bb8), 0x4c566a),
            (color(0xb8db87), 0xa3be8c),
            (color(0xe26a75), 0xbf616a),
            (color(0xe06c75), 0x8fbcbb),
        ],
    ),
    (
        "one-dark",
        &[
            (chrome::TEXT, 0x383a42),
            (chrome::BACKGROUND, 0xfafafa),
            (chrome::SUBDUED, 0x696c77),
            (chrome::CHROME, 0xfafafa),
            (chrome::SHEET, 0xf0f0f1),
            (chrome::BAND, 0xeaeaeb),
            (chrome::BORDER, 0xd1d1d2),
            (color(0x8f9bb4), 0xa0a1a7),
            (chrome::LABEL, 0x696c77),
            (chrome::SUCCESS, 0x50a14f),
            (chrome::ERROR, 0xe45649),
            (chrome::WARNING, 0xc18401),
            (chrome::INFO, 0x4078f2),
            (color(0x9d7cd8), 0xa626a4),
            (color(0xf5a742), 0x986801),
            (color(0x7fd88f), 0x50a14f),
            (color(0xfab283), 0x4078f2),
            (color(0x56b6c2), 0x0184bc),
            (color(0xeeeeee), 0x383a42),
            (color(0x808080), 0xa0a1a7),
            (chrome::GOOD, 0xe1f3df),
            (chrome::BAD, 0xf5e2e1),
            (color(0x5d1805), 0xfafafa),
            (color(0xe5c07b), 0xc18401),
            (color(0xb35e64), 0xe45649),
            (color(0xb48f4a), 0xc18401),
            (color(0x4fa884), 0x50a14f),
            (color(0x5d8ec2), 0x4078f2),
            (color(0x828bb8), 0x0184bc),
            (color(0xb8db87), 0x489447),
            (color(0xe26a75), 0xd65145),
            (color(0xe06c75), 0xe45649),
        ],
    ),
    (
        "one-dark-pro",
        &[
            (chrome::TEXT, 0x383a42),
            (chrome::BACKGROUND, 0xfafafa),
            (chrome::SUBDUED, 0x696c77),
            (chrome::CHROME, 0xfafafa),
            (chrome::SHEET, 0xf0f0f1),
            (chrome::BAND, 0xe5e5e6),
            (chrome::BORDER, 0xd1d1d2),
            (color(0x8f9bb4), 0x696c77),
            (chrome::LABEL, 0x696c77),
            (chrome::SUCCESS, 0x50a14f),
            (chrome::ERROR, 0xca1243),
            (chrome::WARNING, 0xc18401),
            (chrome::INFO, 0x4078f2),
            (color(0x9d7cd8), 0xca1243),
            (color(0xf5a742), 0xd75f00),
            (color(0x7fd88f), 0x50a14f),
            (color(0xfab283), 0xa626a4),
            (color(0x56b6c2), 0x4078f2),
            (color(0xeeeeee), 0x383a42),
            (color(0x808080), 0xa0a1a7),
            (chrome::GOOD, 0xe1f3df),
            (chrome::BAD, 0xf5e2e7),
            (color(0x5d1805), 0xfafafa),
            (color(0xe5c07b), 0xa626a4),
            (color(0xb35e64), 0xca1243),
            (color(0xb48f4a), 0xc18401),
            (color(0x4fa884), 0x50a14f),
            (color(0x5d8ec2), 0x4078f2),
            (color(0x828bb8), 0x0184bc),
            (color(0xb8db87), 0x489447),
            (color(0xe26a75), 0xb00f3a),
            (color(0xe06c75), 0xca1243),
        ],
    ),
    (
        "orng",
        &[
            (chrome::TEXT, 0x1a1a1a),
            (chrome::BACKGROUND, 0xffffff),
            (chrome::SUBDUED, 0x8a8a8a),
            (chrome::CHROME, 0xffffff),
            (chrome::SHEET, 0xfff7f1),
            (chrome::BAND, 0xf5f0eb),
            (chrome::BORDER, 0xec5b2b),
            (color(0x8f9bb4), 0x8a8a8a),
            (chrome::LABEL, 0x8a8a8a),
            (chrome::SUCCESS, 0x0062d1),
            (chrome::ERROR, 0xd1383d),
            (chrome::WARNING, 0xec5b2b),
            (chrome::INFO, 0x318795),
            (color(0x9d7cd8), 0xec5b2b),
            (color(0xf5a742), 0xec5b2b),
            (color(0x7fd88f), 0x0062d1),
            (color(0xfab283), 0xec5b2b),
            (color(0x56b6c2), 0x318795),
            (color(0xeeeeee), 0x1a1a1a),
            (color(0x808080), 0x8a8a8a),
            (chrome::GOOD, 0xd0e5f5),
            (chrome::BAD, 0xe7c8cb),
            (color(0x5d1805), 0xffffff),
            (color(0xe5c07b), 0xb0851f),
            (color(0xb35e64), 0xd1383d),
            (color(0xb48f4a), 0xec5b2b),
            (color(0x4fa884), 0x0062d1),
            (color(0x5d8ec2), 0x318795),
            (color(0x828bb8), 0x7086b5),
            (color(0xb8db87), 0x0062d1),
            (color(0xe26a75), 0xf52a65),
            (color(0xe06c75), 0xd1383d),
        ],
    ),
    (
        "osaka-jade",
        &[
            (chrome::TEXT, 0x111c18),
            (chrome::BACKGROUND, 0xf6f5dd),
            (chrome::SUBDUED, 0x53685b),
            (chrome::CHROME, 0xf6f5dd),
            (chrome::SHEET, 0xe8e7cc),
            (chrome::BAND, 0xd5d4b8),
            (chrome::BORDER, 0xa8a78c),
            (color(0x8f9bb4), 0x53685b),
            (chrome::LABEL, 0x53685b),
            (chrome::SUCCESS, 0x3d7a52),
            (chrome::ERROR, 0xc7392d),
            (chrome::WARNING, 0xb5a020),
            (chrome::INFO, 0x1faa90),
            (color(0x9d7cd8), 0x1faa90),
            (color(0xf5a742), 0x111c18),
            (color(0x7fd88f), 0x3d7a52),
            (color(0xfab283), 0x1faa90),
            (color(0x56b6c2), 0x3d7a52),
            (color(0xeeeeee), 0x111c18),
            (color(0x808080), 0x53685b),
            (chrome::GOOD, 0xd5e5da),
            (chrome::BAD, 0xe5d5d5),
            (color(0x5d1805), 0xf6f5dd),
            (color(0xe5c07b), 0xa8527a),
            (color(0xb35e64), 0xc7392d),
            (color(0xb48f4a), 0xb5a020),
            (color(0x4fa884), 0x3d7a52),
            (color(0x5d8ec2), 0x1faa90),
            (color(0x828bb8), 0x1faa90),
            (color(0xb8db87), 0x3d7a52),
            (color(0xe26a75), 0xc7392d),
            (color(0xe06c75), 0x111c18),
        ],
    ),
    (
        "palenight",
        &[
            (chrome::TEXT, 0x292d3e),
            (chrome::BACKGROUND, 0xfafafa),
            (chrome::SUBDUED, 0x8796b0),
            (chrome::CHROME, 0xfafafa),
            (chrome::SHEET, 0xf5f5f5),
            (chrome::BAND, 0xe7e7e8),
            (chrome::BORDER, 0xe0e0e0),
            (color(0x8f9bb4), 0x8796b0),
            (chrome::LABEL, 0x8796b0),
            (chrome::SUCCESS, 0x91b859),
            (chrome::ERROR, 0xe53935),
            (chrome::WARNING, 0xffb300),
            (chrome::INFO, 0xf4511e),
            (color(0x9d7cd8), 0xa854f2),
            (color(0xf5a742), 0xf4511e),
            (color(0x7fd88f), 0x91b859),
            (color(0xfab283), 0x4976eb),
            (color(0x56b6c2), 0x00acc1),
            (color(0xeeeeee), 0x292d3e),
            (color(0x808080), 0x8796b0),
            (chrome::GOOD, 0xe8f5e9),
            (chrome::BAD, 0xffebee),
            (color(0x5d1805), 0xfafafa),
            (color(0xe5c07b), 0xffb300),
            (color(0xb35e64), 0xe53935),
            (color(0xb48f4a), 0xffb300),
            (color(0x4fa884), 0x91b859),
            (color(0x5d8ec2), 0xf4511e),
            (color(0x828bb8), 0x00acc1),
            (color(0xb8db87), 0x91b859),
            (color(0xe26a75), 0xe53935),
            (color(0xe06c75), 0x292d3e),
        ],
    ),
    (
        "rosepine",
        &[
            (chrome::TEXT, 0x575279),
            (chrome::BACKGROUND, 0xfaf4ed),
            (chrome::SUBDUED, 0x9893a5),
            (chrome::CHROME, 0xfaf4ed),
            (chrome::SHEET, 0xfffaf3),
            (chrome::BAND, 0xf2e9e1),
            (chrome::BORDER, 0xdfdad9),
            (color(0x8f9bb4), 0x9893a5),
            (chrome::LABEL, 0x9893a5),
            (chrome::SUCCESS, 0x286983),
            (chrome::ERROR, 0xb4637a),
            (chrome::WARNING, 0xea9d34),
            (chrome::INFO, 0x56949f),
            (color(0x9d7cd8), 0x907aa9),
            (color(0xf5a742), 0xb4637a),
            (color(0x7fd88f), 0x286983),
            (color(0xfab283), 0x31748f),
            (color(0x56b6c2), 0xd7827e),
            (color(0xeeeeee), 0x575279),
            (color(0x808080), 0xdfdad9),
            (chrome::GOOD, 0xe5f2f3),
            (chrome::BAD, 0xfce5e8),
            (color(0x5d1805), 0xfaf4ed),
            (color(0xe5c07b), 0xea9d34),
            (color(0xb35e64), 0xb4637a),
            (color(0xb48f4a), 0xea9d34),
            (color(0x4fa884), 0x286983),
            (color(0x5d8ec2), 0x56949f),
            (color(0x828bb8), 0x907aa9),
            (color(0xb8db87), 0x286983),
            (color(0xe26a75), 0xb4637a),
            (color(0xe06c75), 0x575279),
        ],
    ),
    (
        "solarized",
        &[
            (chrome::TEXT, 0x657b83),
            (chrome::BACKGROUND, 0xfdf6e3),
            (chrome::SUBDUED, 0x93a1a1),
            (chrome::CHROME, 0xfdf6e3),
            (chrome::SHEET, 0xeee8d5),
            (chrome::BAND, 0xeee8d5),
            (chrome::BORDER, 0xeee8d5),
            (color(0x8f9bb4), 0x93a1a1),
            (chrome::LABEL, 0x93a1a1),
            (chrome::SUCCESS, 0x859900),
            (chrome::ERROR, 0xdc322f),
            (chrome::WARNING, 0xb58900),
            (chrome::INFO, 0xcb4b16),
            (color(0x9d7cd8), 0x268bd2),
            (color(0xf5a742), 0xcb4b16),
            (color(0x7fd88f), 0x859900),
            (color(0xfab283), 0x2aa198),
            (color(0x56b6c2), 0x6c71c4),
            (color(0xeeeeee), 0x657b83),
            (color(0x808080), 0x93a1a1),
            (chrome::GOOD, 0xeee8d5),
            (chrome::BAD, 0xeee8d5),
            (color(0x5d1805), 0xfdf6e3),
            (color(0xe5c07b), 0xb58900),
            (color(0xb35e64), 0xdc322f),
            (color(0xb48f4a), 0xb58900),
            (color(0x4fa884), 0x859900),
            (color(0x5d8ec2), 0xcb4b16),
            (color(0x828bb8), 0x93a1a1),
            (color(0xb8db87), 0x859900),
            (color(0xe26a75), 0xdc322f),
            (color(0xe06c75), 0x2aa198),
        ],
    ),
    (
        "synthwave84",
        &[
            (chrome::TEXT, 0x262335),
            (chrome::BACKGROUND, 0xfafafa),
            (chrome::SUBDUED, 0x5c5c8a),
            (chrome::CHROME, 0xfafafa),
            (chrome::SHEET, 0xf5f5f5),
            (chrome::BAND, 0xeeeeee),
            (chrome::BORDER, 0xe0e0e0),
            (color(0x8f9bb4), 0x5c5c8a),
            (chrome::LABEL, 0x5c5c8a),
            (chrome::SUCCESS, 0x4caf50),
            (chrome::ERROR, 0xf44336),
            (chrome::WARNING, 0xff9800),
            (chrome::INFO, 0xff5722),
            (color(0x9d7cd8), 0xe91e63),
            (color(0xf5a742), 0xff5722),
            (color(0x7fd88f), 0x4caf50),
            (color(0xfab283), 0x00bcd4),
            (color(0x56b6c2), 0x9c27b0),
            (color(0xeeeeee), 0x262335),
            (color(0x808080), 0xe0e0e0),
            (chrome::GOOD, 0xe8f5e9),
            (chrome::BAD, 0xffebee),
            (color(0x5d1805), 0xfafafa),
            (color(0xe5c07b), 0xff9800),
            (color(0xb35e64), 0xf44336),
            (color(0xb48f4a), 0xff9800),
            (color(0x4fa884), 0x4caf50),
            (color(0x5d8ec2), 0xff5722),
            (color(0x828bb8), 0x9c27b0),
            (color(0xb8db87), 0x4caf50),
            (color(0xe26a75), 0xf44336),
            (color(0xe06c75), 0x262335),
        ],
    ),
    (
        "tokyonight",
        &[
            (chrome::TEXT, 0x3760bf),
            (chrome::BACKGROUND, 0xe1e2e7),
            (chrome::SUBDUED, 0x8990a3),
            (chrome::CHROME, 0xe1e2e7),
            (chrome::SHEET, 0xd5d6db),
            (chrome::BAND, 0xc8c9ce),
            (chrome::BORDER, 0x737a8c),
            (color(0x8f9bb4), 0x8990a3),
            (chrome::LABEL, 0x8990a3),
            (chrome::SUCCESS, 0x587539),
            (chrome::ERROR, 0xf52a65),
            (chrome::WARNING, 0xb15c00),
            (chrome::INFO, 0x2e7de9),
            (color(0x9d7cd8), 0x9854f1),
            (color(0xf5a742), 0xb15c00),
            (color(0x7fd88f), 0x587539),
            (color(0xfab283), 0x2e7de9),
            (color(0x56b6c2), 0x007197),
            (color(0xeeeeee), 0x3760bf),
            (color(0x808080), 0x8990a3),
            (chrome::GOOD, 0xc5d5c5),
            (chrome::BAD, 0xe7c8cb),
            (color(0x5d1805), 0xe1e2e7),
            (color(0xe5c07b), 0x8c6c3e),
            (color(0xb35e64), 0xf52a65),
            (color(0xb48f4a), 0xb15c00),
            (color(0x4fa884), 0x587539),
            (color(0x5d8ec2), 0x2e7de9),
            (color(0x828bb8), 0x7086b5),
            (color(0xb8db87), 0x4db380),
            (color(0xe26a75), 0xf52a65),
            (color(0xe06c75), 0xf52a65),
        ],
    ),
    (
        "vercel",
        &[
            (chrome::TEXT, 0x171717),
            (chrome::BACKGROUND, 0xffffff),
            (chrome::SUBDUED, 0x666666),
            (chrome::CHROME, 0xffffff),
            (chrome::SHEET, 0xfafafa),
            (chrome::BAND, 0xeaeaea),
            (chrome::BORDER, 0xeaeaea),
            (color(0x8f9bb4), 0x666666),
            (chrome::LABEL, 0x666666),
            (chrome::SUCCESS, 0x388e3c),
            (chrome::ERROR, 0xdc3545),
            (chrome::WARNING, 0xff9500),
            (chrome::INFO, 0x0070f3),
            (color(0x9d7cd8), 0x8e4ec6),
            (color(0xf5a742), 0xe93d82),
            (color(0x7fd88f), 0x46a758),
            (color(0xfab283), 0x0070f3),
            (color(0x56b6c2), 0x12a594),
            (color(0xeeeeee), 0x171717),
            (color(0x808080), 0x999999),
            (chrome::GOOD, 0xd6f5d6),
            (chrome::BAD, 0xffe5e5),
            (color(0x5d1805), 0xffffff),
            (color(0xe5c07b), 0xffb224),
            (color(0xb35e64), 0xdc3545),
            (color(0xb48f4a), 0xff9500),
            (color(0x4fa884), 0x388e3c),
            (color(0x5d8ec2), 0x0070f3),
            (color(0x828bb8), 0x666666),
            (color(0xb8db87), 0x46a758),
            (color(0xe26a75), 0xe5484d),
            (color(0xe06c75), 0x0070f3),
        ],
    ),
    (
        "vesper",
        &[
            (chrome::TEXT, 0x101010),
            (chrome::BACKGROUND, 0xffffff),
            (chrome::SUBDUED, 0xa0a0a0),
            (chrome::CHROME, 0xffffff),
            (chrome::SHEET, 0xf0f0f0),
            (chrome::BAND, 0xe0e0e0),
            (chrome::BORDER, 0xd0d0d0),
            (color(0x8f9bb4), 0xa0a0a0),
            (chrome::LABEL, 0xa0a0a0),
            (chrome::SUCCESS, 0x99ffe4),
            (chrome::ERROR, 0xff8080),
            (chrome::WARNING, 0xffc799),
            (chrome::INFO, 0xffc799),
            (color(0x9d7cd8), 0xffc799),
            (color(0xf5a742), 0x101010),
            (color(0x7fd88f), 0xa0a0a0),
            (color(0xfab283), 0xffc799),
            (color(0x56b6c2), 0xa0a0a0),
            (color(0xeeeeee), 0x101010),
            (color(0x808080), 0x65737e),
            (chrome::GOOD, 0xe8f5e8),
            (chrome::BAD, 0xf5e8e8),
            (color(0x5d1805), 0xffffff),
            (color(0xe5c07b), 0x101010),
            (color(0xb35e64), 0xff8080),
            (color(0xb48f4a), 0xffc799),
            (color(0x4fa884), 0x99ffe4),
            (color(0x5d8ec2), 0xffc799),
            (color(0x828bb8), 0xa0a0a0),
            (color(0xb8db87), 0x99ffe4),
            (color(0xe26a75), 0xff8080),
            (color(0xe06c75), 0x101010),
        ],
    ),
    (
        "zenburn",
        &[
            (chrome::TEXT, 0x3f3f3f),
            (chrome::BACKGROUND, 0xffffef),
            (chrome::SUBDUED, 0x6f6f6f),
            (chrome::CHROME, 0xffffef),
            (chrome::SHEET, 0xf5f5e5),
            (chrome::BAND, 0xebebdb),
            (chrome::BORDER, 0xd0d0c0),
            (color(0x8f9bb4), 0x6f6f6f),
            (chrome::LABEL, 0x6f6f6f),
            (chrome::SUCCESS, 0x5f8f5f),
            (chrome::ERROR, 0x8f5f5f),
            (chrome::WARNING, 0x8f8f5f),
            (chrome::INFO, 0x8f7f5f),
            (color(0x9d7cd8), 0x8f8f5f),
            (color(0xf5a742), 0x8f7f5f),
            (color(0x7fd88f), 0x5f8f5f),
            (color(0xfab283), 0x5f7f8f),
            (color(0x56b6c2), 0x5f8f8f),
            (color(0xeeeeee), 0x3f3f3f),
            (color(0x808080), 0x6f6f6f),
            (chrome::GOOD, 0xefffef),
            (chrome::BAD, 0xffefef),
            (color(0x5d1805), 0xffffef),
            (color(0xe5c07b), 0x8f8f5f),
            (color(0xb35e64), 0x8f5f5f),
            (color(0xb48f4a), 0x8f8f5f),
            (color(0x4fa884), 0x5f8f5f),
            (color(0x5d8ec2), 0x8f7f5f),
            (color(0x828bb8), 0x5f8f8f),
            (color(0xb8db87), 0x5f8f5f),
            (color(0xe26a75), 0x8f5f5f),
            (color(0xe06c75), 0x3f3f3f),
        ],
    ),
];

pub(crate) const THEMES: &[(&str, &[(Color, u32)])] = &[
    (
        "aura",
        &[
            (chrome::TEXT, 0xedecee),
            (chrome::BACKGROUND, 0x0f0f0f),
            (chrome::SUBDUED, 0x6d6d6d),
            (chrome::CHROME, 0x0f0f0f),
            (chrome::SHEET, 0x15141b),
            (chrome::BAND, 0x15141b),
            (chrome::BORDER, 0x2d2d2d),
            (color(0x8f9bb4), 0x6d6d6d),
            (chrome::LABEL, 0x6d6d6d),
            (chrome::SUCCESS, 0x61ffca),
            (chrome::ERROR, 0xff6767),
            (chrome::WARNING, 0xffca85),
            (chrome::INFO, 0xa277ff),
            (color(0x9d7cd8), 0xa277ff),
            (color(0xf5a742), 0xa277ff),
            (color(0x7fd88f), 0x61ffca),
            (color(0xfab283), 0xa277ff),
            (color(0x56b6c2), 0xa277ff),
            (color(0xeeeeee), 0xedecee),
            (color(0x808080), 0x6d6d6d),
            (chrome::GOOD, 0x162620),
            (chrome::BAD, 0x26161a),
            (color(0x5d1805), 0x0f0f0f),
            (color(0xe5c07b), 0xa277ff),
            (color(0xb35e64), 0xff6767),
            (color(0xb48f4a), 0xffca85),
            (color(0x4fa884), 0x61ffca),
            (color(0x5d8ec2), 0xa277ff),
            (color(0x828bb8), 0x6d6d6d),
            (color(0xb8db87), 0x61ffca),
            (color(0xe26a75), 0xff6767),
            (color(0xe06c75), 0xa277ff),
        ],
    ),
    (
        "ayu",
        &[
            (chrome::TEXT, 0xbfbdb6),
            (chrome::BACKGROUND, 0x0b0e14),
            (chrome::SUBDUED, 0x565b66),
            (chrome::CHROME, 0x0b0e14),
            (chrome::SHEET, 0x0f131a),
            (chrome::BAND, 0x0d1017),
            (chrome::BORDER, 0x6c7380),
            (color(0x8f9bb4), 0x565b66),
            (chrome::LABEL, 0x565b66),
            (chrome::SUCCESS, 0x7fd962),
            (chrome::ERROR, 0xd95757),
            (chrome::WARNING, 0xe6b673),
            (chrome::INFO, 0x39bae6),
            (color(0x9d7cd8), 0xd2a6ff),
            (color(0xf5a742), 0xffb454),
            (color(0x7fd88f), 0xaad94c),
            (color(0xfab283), 0x59c2ff),
            (color(0x56b6c2), 0x39bae6),
            (color(0xeeeeee), 0xbfbdb6),
            (color(0x808080), 0x565b66),
            (color(0x5d1805), 0x0b0e14),
            (color(0xe5c07b), 0xe6b673),
            (color(0xb35e64), 0xd95757),
            (color(0xb48f4a), 0xe6b673),
            (color(0x4fa884), 0x7fd962),
            (color(0x5d8ec2), 0x39bae6),
            (color(0x828bb8), 0xacb6bf),
            (color(0xb8db87), 0xaad94c),
            (color(0xe26a75), 0xf07178),
            (color(0xe06c75), 0x59c2ff),
        ],
    ),
    (
        "carbonfox",
        &[
            (chrome::TEXT, 0xf2f4f8),
            (chrome::BACKGROUND, 0x161616),
            (chrome::SUBDUED, 0x7d848f),
            (chrome::CHROME, 0x161616),
            (chrome::SHEET, 0x1a1a1a),
            (chrome::BAND, 0x1e1e1e),
            (chrome::BORDER, 0x303030),
            (color(0x8f9bb4), 0x7d848f),
            (chrome::LABEL, 0x7d848f),
            (chrome::SUCCESS, 0x25be6a),
            (chrome::ERROR, 0xee5396),
            (chrome::WARNING, 0xf1c21b),
            (chrome::INFO, 0x78a9ff),
            (color(0x9d7cd8), 0x8cb6ff),
            (color(0xf5a742), 0xffffff),
            (color(0x7fd88f), 0x25be6a),
            (color(0xfab283), 0x33b1ff),
            (color(0x56b6c2), 0x33b1ff),
            (color(0xeeeeee), 0xa9afbc),
            (color(0x808080), 0x303030),
            (chrome::GOOD, 0x0f2418),
            (chrome::BAD, 0x2a1216),
            (color(0x5d1805), 0x161616),
            (color(0xe5c07b), 0x08bdba),
            (color(0xb35e64), 0xee5396),
            (color(0xb48f4a), 0xf1c21b),
            (color(0x4fa884), 0x25be6a),
            (color(0x5d8ec2), 0x78a9ff),
            (color(0x828bb8), 0x78a9ff),
            (color(0xb8db87), 0x7dffaa),
            (color(0xe26a75), 0xff9999),
            (color(0xe06c75), 0xdfdfe0),
        ],
    ),
    (
        "catppuccin",
        &[
            (chrome::TEXT, 0xcdd6f4),
            (chrome::BACKGROUND, 0x1e1e2e),
            (chrome::SUBDUED, 0x9399b2),
            (chrome::CHROME, 0x1e1e2e),
            (chrome::SHEET, 0x181825),
            (chrome::BAND, 0x11111b),
            (chrome::BORDER, 0x313244),
            (color(0x8f9bb4), 0x9399b2),
            (chrome::LABEL, 0x9399b2),
            (chrome::SUCCESS, 0xa6e3a1),
            (chrome::ERROR, 0xf38ba8),
            (chrome::WARNING, 0xf9e2af),
            (chrome::INFO, 0x94e2d5),
            (color(0x9d7cd8), 0xcba6f7),
            (color(0xf5a742), 0xfab387),
            (color(0x7fd88f), 0xa6e3a1),
            (color(0xfab283), 0x89b4fa),
            (color(0x56b6c2), 0x89dceb),
            (color(0xeeeeee), 0xcdd6f4),
            (color(0x808080), 0xa6adc8),
            (chrome::GOOD, 0x1e2a25),
            (chrome::BAD, 0x32232a),
            (color(0x5d1805), 0x1e1e2e),
            (color(0xe5c07b), 0xf9e2af),
            (color(0xb35e64), 0xf38ba8),
            (color(0xb48f4a), 0xf9e2af),
            (color(0x4fa884), 0xa6e3a1),
            (color(0x5d8ec2), 0x94e2d5),
            (color(0x828bb8), 0xfab387),
            (color(0xb8db87), 0xa6e3a1),
            (color(0xe26a75), 0xf38ba8),
            (color(0xe06c75), 0xf38ba8),
        ],
    ),
    (
        "catppuccin-frappe",
        &[
            (chrome::TEXT, 0xc6d0f5),
            (chrome::BACKGROUND, 0x303446),
            (chrome::SUBDUED, 0x949cb8),
            (chrome::CHROME, 0x303446),
            (chrome::SHEET, 0x292c3c),
            (chrome::BAND, 0x232634),
            (chrome::BORDER, 0x414559),
            (color(0x8f9bb4), 0x949cb8),
            (chrome::LABEL, 0x949cb8),
            (chrome::SUCCESS, 0xa6d189),
            (chrome::ERROR, 0xe78284),
            (chrome::WARNING, 0xe5c890),
            (chrome::INFO, 0x81c8be),
            (color(0x9d7cd8), 0xca9ee6),
            (color(0xf5a742), 0xef9f76),
            (color(0x7fd88f), 0xa6d189),
            (color(0xfab283), 0x8da4e2),
            (color(0x56b6c2), 0x99d1db),
            (color(0xeeeeee), 0xc6d0f5),
            (color(0x808080), 0xa5adce),
            (chrome::GOOD, 0x223025),
            (chrome::BAD, 0x2f242b),
            (color(0x5d1805), 0x303446),
            (color(0xe5c07b), 0xe5c890),
            (color(0xb35e64), 0xe78284),
            (color(0xb48f4a), 0xe5c890),
            (color(0x4fa884), 0xa6d189),
            (color(0x5d8ec2), 0x81c8be),
            (color(0x828bb8), 0xef9f76),
            (color(0xb8db87), 0xa6d189),
            (color(0xe26a75), 0xe78284),
            (color(0xe06c75), 0xe78284),
        ],
    ),
    (
        "catppuccin-macchiato",
        &[
            (chrome::TEXT, 0xcad3f5),
            (chrome::BACKGROUND, 0x24273a),
            (chrome::SUBDUED, 0x939ab7),
            (chrome::CHROME, 0x24273a),
            (chrome::SHEET, 0x1e2030),
            (chrome::BAND, 0x181926),
            (chrome::BORDER, 0x363a4f),
            (color(0x8f9bb4), 0x939ab7),
            (chrome::LABEL, 0x939ab7),
            (chrome::SUCCESS, 0xa6da95),
            (chrome::ERROR, 0xed8796),
            (chrome::WARNING, 0xeed49f),
            (chrome::INFO, 0x8bd5ca),
            (color(0x9d7cd8), 0xc6a0f6),
            (color(0xf5a742), 0xf5a97f),
            (color(0x7fd88f), 0xa6da95),
            (color(0xfab283), 0x8aadf4),
            (color(0x56b6c2), 0x91d7e3),
            (color(0xeeeeee), 0xcad3f5),
            (color(0x808080), 0xa5adcb),
            (chrome::GOOD, 0x223025),
            (chrome::BAD, 0x2f242b),
            (color(0x5d1805), 0x24273a),
            (color(0xe5c07b), 0xeed49f),
            (color(0xb35e64), 0xed8796),
            (color(0xb48f4a), 0xeed49f),
            (color(0x4fa884), 0xa6da95),
            (color(0x5d8ec2), 0x8bd5ca),
            (color(0x828bb8), 0xf5a97f),
            (color(0xb8db87), 0xa6da95),
            (color(0xe26a75), 0xed8796),
            (color(0xe06c75), 0xed8796),
        ],
    ),
    (
        "cobalt2",
        &[
            (chrome::TEXT, 0xffffff),
            (chrome::BACKGROUND, 0x193549),
            (chrome::SUBDUED, 0xadb7c9),
            (chrome::CHROME, 0x193549),
            (chrome::SHEET, 0x122738),
            (chrome::BAND, 0x1f4662),
            (chrome::BORDER, 0x1f4662),
            (color(0x8f9bb4), 0xadb7c9),
            (chrome::LABEL, 0xadb7c9),
            (chrome::SUCCESS, 0x9eff80),
            (chrome::ERROR, 0xff0088),
            (chrome::WARNING, 0xffc600),
            (chrome::INFO, 0xff9d00),
            (color(0x9d7cd8), 0xffc600),
            (color(0xf5a742), 0xff628c),
            (color(0x7fd88f), 0x9eff80),
            (color(0xfab283), 0x0088ff),
            (color(0x56b6c2), 0x2affdf),
            (color(0xeeeeee), 0xffffff),
            (color(0x808080), 0x2d5a7b),
            (chrome::GOOD, 0x1a3a2a),
            (chrome::BAD, 0x3a1a2a),
            (color(0x5d1805), 0x193549),
            (color(0xe5c07b), 0x2affdf),
            (color(0xb35e64), 0xff0088),
            (color(0xb48f4a), 0xffc600),
            (color(0x4fa884), 0x9eff80),
            (color(0x5d8ec2), 0xff9d00),
            (color(0x828bb8), 0x2affdf),
            (color(0xb8db87), 0xb9ff9f),
            (color(0xe26a75), 0xff5fb3),
            (color(0xe06c75), 0xffffff),
        ],
    ),
    (
        "cursor",
        &[
            (chrome::TEXT, 0xe4e4e4),
            (chrome::BACKGROUND, 0x181818),
            (chrome::SUBDUED, 0xe4e4e4),
            (chrome::CHROME, 0x181818),
            (chrome::SHEET, 0x141414),
            (chrome::BAND, 0x262626),
            (chrome::BORDER, 0xe4e4e4),
            (color(0x8f9bb4), 0xe4e4e4),
            (chrome::LABEL, 0xe4e4e4),
            (chrome::SUCCESS, 0x3fa266),
            (chrome::ERROR, 0xe34671),
            (chrome::WARNING, 0xf1b467),
            (chrome::INFO, 0x81a1c1),
            (color(0x9d7cd8), 0xaaa0fa),
            (color(0xf5a742), 0xf8c762),
            (color(0x7fd88f), 0xe394dc),
            (color(0xfab283), 0xe4e4e4),
            (color(0x56b6c2), 0x81a1c1),
            (color(0xeeeeee), 0xe4e4e4),
            (color(0x808080), 0xe4e4e4),
            (chrome::GOOD, 0x3fa266),
            (chrome::BAD, 0xb80049),
            (color(0x5d1805), 0x181818),
            (color(0xe5c07b), 0xefb080),
            (color(0xb35e64), 0xe34671),
            (color(0xb48f4a), 0xf1b467),
            (color(0x4fa884), 0x3fa266),
            (color(0x5d8ec2), 0x81a1c1),
            (color(0x828bb8), 0xe4e4e4),
            (color(0xb8db87), 0x70b489),
            (color(0xe26a75), 0xfc6b83),
            (color(0xe06c75), 0xe4e4e4),
        ],
    ),
    (
        "dracula",
        &[
            (chrome::TEXT, 0xf8f8f2),
            (chrome::BACKGROUND, 0x282a36),
            (chrome::SUBDUED, 0x6272a4),
            (chrome::CHROME, 0x282a36),
            (chrome::SHEET, 0x21222c),
            (chrome::BAND, 0x44475a),
            (chrome::BORDER, 0x44475a),
            (color(0x8f9bb4), 0x6272a4),
            (chrome::LABEL, 0x6272a4),
            (chrome::SUCCESS, 0x50fa7b),
            (chrome::ERROR, 0xff5555),
            (chrome::WARNING, 0xf1fa8c),
            (chrome::INFO, 0xffb86c),
            (color(0x9d7cd8), 0xbd93f9),
            (color(0xf5a742), 0xffb86c),
            (color(0x7fd88f), 0x50fa7b),
            (color(0xfab283), 0xbd93f9),
            (color(0x56b6c2), 0xff79c6),
            (color(0xeeeeee), 0xf8f8f2),
            (color(0x808080), 0x6272a4),
            (chrome::GOOD, 0x1a3a1a),
            (chrome::BAD, 0x3a1a1a),
            (color(0x5d1805), 0x282a36),
            (color(0xe5c07b), 0x8be9fd),
            (color(0xb35e64), 0xff5555),
            (color(0xb48f4a), 0xf1fa8c),
            (color(0x4fa884), 0x50fa7b),
            (color(0x5d8ec2), 0xffb86c),
            (color(0x828bb8), 0x6272a4),
            (color(0xb8db87), 0x50fa7b),
            (color(0xe26a75), 0xff5555),
            (color(0xe06c75), 0xf8f8f2),
        ],
    ),
    (
        "everforest",
        &[
            (chrome::TEXT, 0xd3c6aa),
            (chrome::BACKGROUND, 0x2d353b),
            (chrome::SUBDUED, 0x7a8478),
            (chrome::CHROME, 0x2d353b),
            (chrome::SHEET, 0x333c43),
            (chrome::BAND, 0x343f44),
            (chrome::BORDER, 0x859289),
            (color(0x8f9bb4), 0x7a8478),
            (chrome::LABEL, 0x7a8478),
            (chrome::SUCCESS, 0xa7c080),
            (chrome::ERROR, 0xe67e80),
            (chrome::WARNING, 0xe69875),
            (chrome::INFO, 0x83c092),
            (color(0x9d7cd8), 0xd699b6),
            (color(0xf5a742), 0xe69875),
            (color(0x7fd88f), 0xa7c080),
            (color(0xfab283), 0xa7c080),
            (color(0x56b6c2), 0x83c092),
            (color(0xeeeeee), 0xd3c6aa),
            (color(0x808080), 0x7a8478),
            (color(0x5d1805), 0x2d353b),
            (color(0xe5c07b), 0xdbbc7f),
            (color(0xb35e64), 0xe67e80),
            (color(0xb48f4a), 0xe69875),
            (color(0x4fa884), 0xa7c080),
            (color(0x5d8ec2), 0x83c092),
            (color(0xe06c75), 0xe67e80),
        ],
    ),
    (
        "flexoki",
        &[
            (chrome::TEXT, 0xcecdc3),
            (chrome::BACKGROUND, 0x100f0f),
            (chrome::SUBDUED, 0x6f6e69),
            (chrome::CHROME, 0x100f0f),
            (chrome::SHEET, 0x1c1b1a),
            (chrome::BAND, 0x282726),
            (chrome::BORDER, 0x575653),
            (color(0x8f9bb4), 0x6f6e69),
            (chrome::LABEL, 0x6f6e69),
            (chrome::SUCCESS, 0x879a39),
            (chrome::ERROR, 0xd14d41),
            (chrome::WARNING, 0xda702c),
            (chrome::INFO, 0x3aa99f),
            (color(0x9d7cd8), 0x8b7ec8),
            (color(0xf5a742), 0xda702c),
            (color(0x7fd88f), 0x3aa99f),
            (color(0xfab283), 0xda702c),
            (color(0x56b6c2), 0x3aa99f),
            (color(0xeeeeee), 0xcecdc3),
            (color(0x808080), 0x6f6e69),
            (chrome::GOOD, 0x152515),
            (chrome::BAD, 0x251515),
            (color(0x5d1805), 0x100f0f),
            (color(0xe5c07b), 0xd0a215),
            (color(0xb35e64), 0xd14d41),
            (color(0xb48f4a), 0xda702c),
            (color(0x4fa884), 0x879a39),
            (color(0x5d8ec2), 0x3aa99f),
            (color(0x828bb8), 0x4385be),
            (color(0xb8db87), 0x879a39),
            (color(0xe26a75), 0xd14d41),
            (color(0xe06c75), 0x4385be),
        ],
    ),
    (
        "github",
        &[
            (chrome::TEXT, 0xc9d1d9),
            (chrome::BACKGROUND, 0x0d1117),
            (chrome::SUBDUED, 0x8b949e),
            (chrome::CHROME, 0x0d1117),
            (chrome::SHEET, 0x010409),
            (chrome::BAND, 0x161b22),
            (chrome::BORDER, 0x30363d),
            (color(0x8f9bb4), 0x8b949e),
            (chrome::LABEL, 0x8b949e),
            (chrome::SUCCESS, 0x3fb950),
            (chrome::ERROR, 0xf85149),
            (chrome::WARNING, 0xe3b341),
            (chrome::INFO, 0xd29922),
            (color(0x9d7cd8), 0x58a6ff),
            (color(0xf5a742), 0xd29922),
            (color(0x7fd88f), 0xff7b72),
            (color(0xfab283), 0x58a6ff),
            (color(0x56b6c2), 0x39c5cf),
            (color(0xeeeeee), 0xc9d1d9),
            (color(0x808080), 0x30363d),
            (chrome::GOOD, 0x033a16),
            (chrome::BAD, 0x67060c),
            (color(0x5d1805), 0x0d1117),
            (color(0xe5c07b), 0xd29922),
            (color(0xb35e64), 0xf85149),
            (color(0xb48f4a), 0xe3b341),
            (color(0x4fa884), 0x3fb950),
            (color(0x5d8ec2), 0xd29922),
            (color(0x828bb8), 0x58a6ff),
            (color(0xb8db87), 0x3fb950),
            (color(0xe26a75), 0xf85149),
            (color(0xe06c75), 0xd29922),
        ],
    ),
    (
        "gruvbox",
        &[
            (chrome::TEXT, 0xebdbb2),
            (chrome::BACKGROUND, 0x282828),
            (chrome::SUBDUED, 0x928374),
            (chrome::CHROME, 0x282828),
            (chrome::SHEET, 0x3c3836),
            (chrome::BAND, 0x504945),
            (chrome::BORDER, 0x665c54),
            (color(0x8f9bb4), 0x928374),
            (chrome::LABEL, 0x928374),
            (chrome::SUCCESS, 0xb8bb26),
            (chrome::ERROR, 0xfb4934),
            (chrome::WARNING, 0xfe8019),
            (chrome::INFO, 0xfabd2f),
            (color(0x9d7cd8), 0x83a598),
            (color(0xf5a742), 0xfe8019),
            (color(0x7fd88f), 0xfabd2f),
            (color(0xfab283), 0x83a598),
            (color(0x56b6c2), 0xb8bb26),
            (color(0xeeeeee), 0xebdbb2),
            (color(0x808080), 0x928374),
            (chrome::GOOD, 0x2a2827),
            (chrome::BAD, 0x2a2222),
            (color(0x5d1805), 0x282828),
            (color(0xe5c07b), 0x8ec07c),
            (color(0xb35e64), 0xfb4934),
            (color(0xb48f4a), 0xfe8019),
            (color(0x4fa884), 0xb8bb26),
            (color(0x5d8ec2), 0xfabd2f),
            (color(0x828bb8), 0x689d6a),
            (color(0xb8db87), 0xb8bb26),
            (color(0xe26a75), 0xfb4934),
            (color(0xe06c75), 0x83a598),
        ],
    ),
    ("high-contrast", CONTRAST),
    (
        "kanagawa",
        &[
            (chrome::TEXT, 0xdcd7ba),
            (chrome::BACKGROUND, 0x1f1f28),
            (chrome::SUBDUED, 0x727169),
            (chrome::CHROME, 0x1f1f28),
            (chrome::SHEET, 0x2a2a37),
            (chrome::BAND, 0x363646),
            (chrome::BORDER, 0x54546d),
            (color(0x8f9bb4), 0x727169),
            (chrome::LABEL, 0x727169),
            (chrome::SUCCESS, 0x98bb6c),
            (chrome::ERROR, 0xe82424),
            (chrome::WARNING, 0xd7a657),
            (chrome::INFO, 0x76946a),
            (color(0x9d7cd8), 0x957fb8),
            (color(0xf5a742), 0xd7a657),
            (color(0x7fd88f), 0x98bb6c),
            (color(0xfab283), 0x7e9cd8),
            (color(0x56b6c2), 0x76946a),
            (color(0xeeeeee), 0xdcd7ba),
            (color(0x808080), 0x727169),
            (chrome::GOOD, 0x202820),
            (chrome::BAD, 0x2d1c1c),
            (color(0x5d1805), 0x1f1f28),
            (color(0xe5c07b), 0xc38d9d),
            (color(0xb35e64), 0xe82424),
            (color(0xb48f4a), 0xd7a657),
            (color(0x4fa884), 0x98bb6c),
            (color(0x5d8ec2), 0x76946a),
            (color(0x828bb8), 0x2d4f67),
            (color(0xb8db87), 0xa9d977),
            (color(0xe26a75), 0xf24a4a),
            (color(0xe06c75), 0xdcd7ba),
        ],
    ),
    (
        "lucent-orng",
        &[
            (chrome::TEXT, 0xeeeeee),
            (chrome::BACKGROUND, 0x000000),
            (chrome::SUBDUED, 0x808080),
            (chrome::CHROME, 0x000000),
            (chrome::SHEET, 0x000000),
            (chrome::BAND, 0x000000),
            (chrome::BORDER, 0xec5b2b),
            (color(0x8f9bb4), 0x808080),
            (chrome::LABEL, 0x808080),
            (chrome::SUCCESS, 0x6ba1e6),
            (chrome::ERROR, 0xe06c75),
            (chrome::WARNING, 0xec5b2b),
            (chrome::INFO, 0x56b6c2),
            (color(0x9d7cd8), 0xec5b2b),
            (color(0xf5a742), 0xee7948),
            (color(0x7fd88f), 0x6ba1e6),
            (color(0xfab283), 0xec5b2b),
            (chrome::GOOD, 0x000000),
            (chrome::BAD, 0x000000),
            (color(0xb35e64), 0xe06c75),
            (color(0xb48f4a), 0xec5b2b),
            (color(0x4fa884), 0x6ba1e6),
            (color(0x5d8ec2), 0x56b6c2),
            (color(0xb8db87), 0x6ba1e6),
        ],
    ),
    (
        "material",
        &[
            (chrome::TEXT, 0xeeffff),
            (chrome::BACKGROUND, 0x263238),
            (chrome::SUBDUED, 0x546e7a),
            (chrome::CHROME, 0x263238),
            (chrome::SHEET, 0x1e272c),
            (chrome::BAND, 0x37474f),
            (chrome::BORDER, 0x37474f),
            (color(0x8f9bb4), 0x546e7a),
            (chrome::LABEL, 0x546e7a),
            (chrome::SUCCESS, 0xc3e88d),
            (chrome::ERROR, 0xf07178),
            (chrome::WARNING, 0xffcb6b),
            (chrome::INFO, 0xffcb6b),
            (color(0x9d7cd8), 0x82aaff),
            (color(0xf5a742), 0xffcb6b),
            (color(0x7fd88f), 0xc3e88d),
            (color(0xfab283), 0x82aaff),
            (color(0x56b6c2), 0xc792ea),
            (color(0xeeeeee), 0xeeffff),
            (color(0x808080), 0x37474f),
            (chrome::GOOD, 0x2e3c2b),
            (chrome::BAD, 0x3c2b2b),
            (color(0x5d1805), 0x263238),
            (color(0xe5c07b), 0xffcb6b),
            (color(0xb35e64), 0xf07178),
            (color(0xb48f4a), 0xffcb6b),
            (color(0x4fa884), 0xc3e88d),
            (color(0x5d8ec2), 0xffcb6b),
            (color(0x828bb8), 0x89ddff),
            (color(0xb8db87), 0xc3e88d),
            (color(0xe26a75), 0xf07178),
            (color(0xe06c75), 0xeeffff),
        ],
    ),
    (
        "matrix",
        &[
            (chrome::TEXT, 0x62ff94),
            (chrome::BACKGROUND, 0x0a0e0a),
            (chrome::SUBDUED, 0x8ca391),
            (chrome::CHROME, 0x0a0e0a),
            (chrome::SHEET, 0x0e130d),
            (chrome::BAND, 0x141c12),
            (chrome::BORDER, 0x1e2a1b),
            (color(0x8f9bb4), 0x8ca391),
            (chrome::LABEL, 0x8ca391),
            (chrome::SUCCESS, 0x62ff94),
            (chrome::ERROR, 0xff4b4b),
            (chrome::WARNING, 0xe6ff57),
            (chrome::INFO, 0x30b3ff),
            (color(0x9d7cd8), 0x00efff),
            (color(0xf5a742), 0xe6ff57),
            (color(0x7fd88f), 0x1cc24b),
            (color(0xfab283), 0x30b3ff),
            (color(0x56b6c2), 0x24f6d9),
            (color(0xeeeeee), 0x62ff94),
            (color(0x808080), 0x8ca391),
            (chrome::GOOD, 0x0f1b11),
            (chrome::BAD, 0x1b1414),
            (color(0x5d1805), 0x0a0e0a),
            (color(0xe5c07b), 0xe6ff57),
            (color(0xb35e64), 0xff4b4b),
            (color(0xb48f4a), 0xe6ff57),
            (color(0x4fa884), 0x62ff94),
            (color(0x5d8ec2), 0x30b3ff),
            (color(0x828bb8), 0x30b3ff),
            (color(0xb8db87), 0x77ffaf),
            (color(0xe26a75), 0xff7171),
            (color(0xe06c75), 0x62ff94),
        ],
    ),
    (
        "mercury",
        &[
            (chrome::TEXT, 0xdddde5),
            (chrome::BACKGROUND, 0x171721),
            (chrome::SUBDUED, 0x9d9da8),
            (chrome::CHROME, 0x171721),
            (chrome::SHEET, 0x10101a),
            (chrome::BAND, 0x272735),
            (chrome::BORDER, 0xb4b7c8),
            (color(0x8f9bb4), 0x9d9da8),
            (chrome::LABEL, 0x9d9da8),
            (chrome::SUCCESS, 0x77c599),
            (chrome::ERROR, 0xfc92b4),
            (chrome::WARNING, 0xfc9b6f),
            (chrome::INFO, 0x77becf),
            (color(0x9d7cd8), 0xffffff),
            (color(0xf5a742), 0xf4f5f9),
            (color(0x7fd88f), 0x77c599),
            (color(0xfab283), 0xffffff),
            (color(0x56b6c2), 0xa7b6f8),
            (color(0xeeeeee), 0xdddde5),
            (color(0x808080), 0xb4b7c8),
            (chrome::GOOD, 0x77c599),
            (chrome::BAD, 0xfc92b4),
            (color(0x5d1805), 0x171721),
            (color(0xe5c07b), 0x77becf),
            (color(0xb35e64), 0xfc92b4),
            (color(0xb48f4a), 0xfc9b6f),
            (color(0x4fa884), 0x77c599),
            (color(0x5d8ec2), 0x77becf),
            (color(0x828bb8), 0x9d9da8),
            (color(0xb8db87), 0x77c599),
            (color(0xe26a75), 0xfc92b4),
            (color(0xe06c75), 0x77becf),
        ],
    ),
    ("monochrome", MONOCHROME),
    (
        "monokai",
        &[
            (chrome::TEXT, 0xf8f8f2),
            (chrome::BACKGROUND, 0x272822),
            (chrome::SUBDUED, 0x75715e),
            (chrome::CHROME, 0x272822),
            (chrome::SHEET, 0x1e1f1c),
            (chrome::BAND, 0x3e3d32),
            (chrome::BORDER, 0x3e3d32),
            (color(0x8f9bb4), 0x75715e),
            (chrome::LABEL, 0x75715e),
            (chrome::SUCCESS, 0xa6e22e),
            (chrome::ERROR, 0xf92672),
            (chrome::WARNING, 0xe6db74),
            (chrome::INFO, 0xfd971f),
            (color(0x9d7cd8), 0xf92672),
            (color(0xf5a742), 0xfd971f),
            (color(0x7fd88f), 0xa6e22e),
            (color(0xfab283), 0x66d9ef),
            (color(0x56b6c2), 0xae81ff),
            (color(0xeeeeee), 0xf8f8f2),
            (color(0x808080), 0x75715e),
            (chrome::GOOD, 0x1a3a1a),
            (chrome::BAD, 0x3a1a1a),
            (color(0x5d1805), 0x272822),
            (color(0xe5c07b), 0x66d9ef),
            (color(0xb35e64), 0xf92672),
            (color(0xb48f4a), 0xe6db74),
            (color(0x4fa884), 0xa6e22e),
            (color(0x5d8ec2), 0xfd971f),
            (color(0x828bb8), 0x75715e),
            (color(0xb8db87), 0xa6e22e),
            (color(0xe26a75), 0xf92672),
            (color(0xe06c75), 0xf8f8f2),
        ],
    ),
    (
        "nightowl",
        &[
            (chrome::TEXT, 0xd6deeb),
            (chrome::BACKGROUND, 0x011627),
            (chrome::SUBDUED, 0x5f7e97),
            (chrome::CHROME, 0x011627),
            (chrome::SHEET, 0x0b253a),
            (chrome::BAND, 0x0b253a),
            (chrome::BORDER, 0x5f7e97),
            (color(0x8f9bb4), 0x5f7e97),
            (chrome::LABEL, 0x5f7e97),
            (chrome::SUCCESS, 0xc5e478),
            (chrome::ERROR, 0xef5350),
            (chrome::WARNING, 0xecc48d),
            (chrome::INFO, 0x82aaff),
            (color(0x9d7cd8), 0x82aaff),
            (color(0xf5a742), 0xecc48d),
            (color(0x7fd88f), 0xc5e478),
            (color(0xfab283), 0x82aaff),
            (color(0x56b6c2), 0x82aaff),
            (color(0xeeeeee), 0xd6deeb),
            (color(0x808080), 0x5f7e97),
            (chrome::GOOD, 0x0a2e1a),
            (chrome::BAD, 0x2d1b1b),
            (color(0x5d1805), 0x011627),
            (color(0xe5c07b), 0xc5e478),
            (color(0xb35e64), 0xef5350),
            (color(0xb48f4a), 0xecc48d),
            (color(0x4fa884), 0xc5e478),
            (color(0x5d8ec2), 0x82aaff),
            (color(0x828bb8), 0x5f7e97),
            (color(0xb8db87), 0xc5e478),
            (color(0xe26a75), 0xef5350),
            (color(0xe06c75), 0xd6deeb),
        ],
    ),
    (
        "nord",
        &[
            (chrome::TEXT, 0xeceff4),
            (chrome::BACKGROUND, 0x2e3440),
            (chrome::SUBDUED, 0x8b95a7),
            (chrome::CHROME, 0x2e3440),
            (chrome::SHEET, 0x3b4252),
            (chrome::BAND, 0x434c5e),
            (chrome::BORDER, 0x434c5e),
            (color(0x8f9bb4), 0x8b95a7),
            (chrome::LABEL, 0x8b95a7),
            (chrome::SUCCESS, 0xa3be8c),
            (chrome::ERROR, 0xbf616a),
            (chrome::WARNING, 0xd08770),
            (chrome::INFO, 0x88c0d0),
            (color(0x9d7cd8), 0x88c0d0),
            (color(0xf5a742), 0xebcb8b),
            (color(0x7fd88f), 0xa3be8c),
            (color(0xfab283), 0x88c0d0),
            (color(0x56b6c2), 0x8fbcbb),
            (color(0xeeeeee), 0xd8dee9),
            (color(0x808080), 0x8b95a7),
            (chrome::GOOD, 0x3b4252),
            (chrome::BAD, 0x3b4252),
            (color(0x5d1805), 0x2e3440),
            (color(0xe5c07b), 0x8fbcbb),
            (color(0xb35e64), 0xbf616a),
            (color(0xb48f4a), 0xd08770),
            (color(0x4fa884), 0xa3be8c),
            (color(0x5d8ec2), 0x88c0d0),
            (color(0x828bb8), 0x8b95a7),
            (color(0xb8db87), 0xa3be8c),
            (color(0xe26a75), 0xbf616a),
            (color(0xe06c75), 0x8fbcbb),
        ],
    ),
    (
        "one-dark",
        &[
            (chrome::TEXT, 0xabb2bf),
            (chrome::BACKGROUND, 0x282c34),
            (chrome::SUBDUED, 0x828997),
            (chrome::CHROME, 0x282c34),
            (chrome::SHEET, 0x21252b),
            (chrome::BAND, 0x353b45),
            (chrome::BORDER, 0x393f4a),
            (color(0x8f9bb4), 0x828997),
            (chrome::LABEL, 0xabb2bf),
            (chrome::SUCCESS, 0x98c379),
            (chrome::ERROR, 0xe06c75),
            (chrome::WARNING, 0xe5c07b),
            (chrome::INFO, 0x61afef),
            (color(0x9d7cd8), 0xc678dd),
            (color(0xf5a742), 0xd19a66),
            (color(0x7fd88f), 0x98c379),
            (color(0xfab283), 0x61afef),
            (color(0xeeeeee), 0xabb2bf),
            (color(0x808080), 0x5c6370),
            (chrome::GOOD, 0x283427),
            (chrome::BAD, 0x36292b),
            (color(0x5d1805), 0x282c34),
            (color(0xb35e64), 0xe06c75),
            (color(0xb48f4a), 0xe5c07b),
            (color(0x4fa884), 0x98c379),
            (color(0x5d8ec2), 0x61afef),
            (color(0x828bb8), 0x56b6c2),
            (color(0xb8db87), 0xaad482),
            (color(0xe26a75), 0xe8828b),
        ],
    ),
    (
        "one-dark-pro",
        &[
            (chrome::TEXT, 0xabb2bf),
            (chrome::BACKGROUND, 0x282c34),
            (chrome::SUBDUED, 0x9da5b4),
            (chrome::CHROME, 0x282c34),
            (chrome::SHEET, 0x21252b),
            (chrome::BAND, 0x323842),
            (chrome::BORDER, 0x3e4452),
            (color(0x8f9bb4), 0x7f848e),
            (chrome::LABEL, 0x9da5b4),
            (chrome::SUCCESS, 0x98c379),
            (chrome::ERROR, 0xe06c75),
            (chrome::WARNING, 0xd19a66),
            (chrome::INFO, 0x61afef),
            (color(0x9d7cd8), 0xe06c75),
            (color(0xf5a742), 0xd19a66),
            (color(0x7fd88f), 0x98c379),
            (color(0xfab283), 0xe5c07b),
            (color(0x56b6c2), 0x61afef),
            (color(0xeeeeee), 0xabb2bf),
            (color(0x808080), 0x7f848e),
            (chrome::GOOD, 0x253b3b),
            (chrome::BAD, 0x3a2d35),
            (color(0x5d1805), 0x282c34),
            (color(0xb35e64), 0xe06c75),
            (color(0xb48f4a), 0xd19a66),
            (color(0x4fa884), 0x98c379),
            (color(0x5d8ec2), 0x61afef),
            (color(0x828bb8), 0x56b6c2),
            (color(0xb8db87), 0xa5e075),
            (color(0xe26a75), 0xff616e),
        ],
    ),
    (
        "orng",
        &[
            (chrome::TEXT, 0xeeeeee),
            (chrome::BACKGROUND, 0x0a0a0a),
            (chrome::SUBDUED, 0x808080),
            (chrome::CHROME, 0x0a0a0a),
            (chrome::SHEET, 0x141414),
            (chrome::BAND, 0x1e1e1e),
            (chrome::BORDER, 0xec5b2b),
            (color(0x8f9bb4), 0x808080),
            (chrome::LABEL, 0x808080),
            (chrome::SUCCESS, 0x6ba1e6),
            (chrome::ERROR, 0xe06c75),
            (chrome::WARNING, 0xec5b2b),
            (chrome::INFO, 0x56b6c2),
            (color(0x9d7cd8), 0xec5b2b),
            (color(0xf5a742), 0xee7948),
            (color(0x7fd88f), 0x6ba1e6),
            (color(0xfab283), 0xec5b2b),
            (chrome::GOOD, 0x162535),
            (color(0xb35e64), 0xe06c75),
            (color(0xb48f4a), 0xec5b2b),
            (color(0x4fa884), 0x6ba1e6),
            (color(0x5d8ec2), 0x56b6c2),
            (color(0xb8db87), 0x6ba1e6),
        ],
    ),
    (
        "osaka-jade",
        &[
            (chrome::TEXT, 0xc1c497),
            (chrome::BACKGROUND, 0x111c18),
            (chrome::SUBDUED, 0x53685b),
            (chrome::CHROME, 0x111c18),
            (chrome::SHEET, 0x1a2520),
            (chrome::BAND, 0x23372b),
            (chrome::BORDER, 0x3d4a44),
            (color(0x8f9bb4), 0x53685b),
            (chrome::LABEL, 0x53685b),
            (chrome::SUCCESS, 0x549e6a),
            (chrome::ERROR, 0xff5345),
            (chrome::WARNING, 0xe5c736),
            (chrome::INFO, 0x2dd5b7),
            (color(0x9d7cd8), 0x2dd5b7),
            (color(0xf5a742), 0xc1c497),
            (color(0x7fd88f), 0x63b07a),
            (color(0xfab283), 0x2dd5b7),
            (color(0x56b6c2), 0x549e6a),
            (color(0xeeeeee), 0xc1c497),
            (color(0x808080), 0x53685b),
            (chrome::GOOD, 0x121f18),
            (chrome::BAD, 0x1f1212),
            (color(0x5d1805), 0x111c18),
            (color(0xe5c07b), 0x549e6a),
            (color(0xb35e64), 0xff5345),
            (color(0xb48f4a), 0xe5c736),
            (color(0x4fa884), 0x549e6a),
            (color(0x5d8ec2), 0x2dd5b7),
            (color(0x828bb8), 0x2dd5b7),
            (color(0xb8db87), 0x63b07a),
            (color(0xe26a75), 0xdb9f9c),
            (color(0xe06c75), 0xc1c497),
        ],
    ),
    (
        "palenight",
        &[
            (chrome::TEXT, 0xa6accd),
            (chrome::BACKGROUND, 0x292d3e),
            (chrome::SUBDUED, 0x676e95),
            (chrome::CHROME, 0x292d3e),
            (chrome::SHEET, 0x1e2132),
            (chrome::BAND, 0x32364a),
            (chrome::BORDER, 0x32364a),
            (color(0x8f9bb4), 0x676e95),
            (chrome::LABEL, 0x676e95),
            (chrome::SUCCESS, 0xc3e88d),
            (chrome::ERROR, 0xf07178),
            (chrome::WARNING, 0xffcb6b),
            (chrome::INFO, 0xf78c6c),
            (color(0x9d7cd8), 0xc792ea),
            (color(0xf5a742), 0xf78c6c),
            (color(0x7fd88f), 0xc3e88d),
            (color(0xfab283), 0x82aaff),
            (color(0x56b6c2), 0x89ddff),
            (color(0xeeeeee), 0xa6accd),
            (color(0x808080), 0x676e95),
            (chrome::GOOD, 0x2e3c2b),
            (chrome::BAD, 0x3c2b2b),
            (color(0x5d1805), 0x292d3e),
            (color(0xe5c07b), 0xffcb6b),
            (color(0xb35e64), 0xf07178),
            (color(0xb48f4a), 0xffcb6b),
            (color(0x4fa884), 0xc3e88d),
            (color(0x5d8ec2), 0xf78c6c),
            (color(0x828bb8), 0x89ddff),
            (color(0xb8db87), 0xc3e88d),
            (color(0xe26a75), 0xf07178),
            (color(0xe06c75), 0xa6accd),
        ],
    ),
    (
        "rosepine",
        &[
            (chrome::TEXT, 0xe0def4),
            (chrome::BACKGROUND, 0x191724),
            (chrome::SUBDUED, 0x6e6a86),
            (chrome::CHROME, 0x191724),
            (chrome::SHEET, 0x1f1d2e),
            (chrome::BAND, 0x26233a),
            (chrome::BORDER, 0x403d52),
            (color(0x8f9bb4), 0x6e6a86),
            (chrome::LABEL, 0x6e6a86),
            (chrome::SUCCESS, 0x31748f),
            (chrome::ERROR, 0xeb6f92),
            (chrome::WARNING, 0xf6c177),
            (chrome::INFO, 0x9ccfd8),
            (color(0x9d7cd8), 0xc4a7e7),
            (color(0xf5a742), 0xeb6f92),
            (color(0x7fd88f), 0x31748f),
            (color(0xfab283), 0x9ccfd8),
            (color(0x56b6c2), 0xebbcba),
            (color(0xeeeeee), 0xe0def4),
            (color(0x808080), 0x403d52),
            (chrome::GOOD, 0x1f2d3a),
            (chrome::BAD, 0x3a1f2d),
            (color(0x5d1805), 0x191724),
            (color(0xe5c07b), 0x9ccfd8),
            (color(0xb35e64), 0xeb6f92),
            (color(0xb48f4a), 0xf6c177),
            (color(0x4fa884), 0x31748f),
            (color(0x5d8ec2), 0x9ccfd8),
            (color(0x828bb8), 0xc4a7e7),
            (color(0xb8db87), 0x31748f),
            (color(0xe26a75), 0xeb6f92),
            (color(0xe06c75), 0xe0def4),
        ],
    ),
    (
        "solarized",
        &[
            (chrome::TEXT, 0x839496),
            (chrome::BACKGROUND, 0x002b36),
            (chrome::SUBDUED, 0x586e75),
            (chrome::CHROME, 0x002b36),
            (chrome::SHEET, 0x073642),
            (chrome::BAND, 0x073642),
            (chrome::BORDER, 0x073642),
            (color(0x8f9bb4), 0x586e75),
            (chrome::LABEL, 0x586e75),
            (chrome::SUCCESS, 0x859900),
            (chrome::ERROR, 0xdc322f),
            (chrome::WARNING, 0xb58900),
            (chrome::INFO, 0xcb4b16),
            (color(0x9d7cd8), 0x268bd2),
            (color(0xf5a742), 0xcb4b16),
            (color(0x7fd88f), 0x859900),
            (color(0xfab283), 0x268bd2),
            (color(0x56b6c2), 0x6c71c4),
            (color(0xeeeeee), 0x839496),
            (color(0x808080), 0x586e75),
            (chrome::GOOD, 0x073642),
            (chrome::BAD, 0x073642),
            (color(0x5d1805), 0x002b36),
            (color(0xe5c07b), 0xb58900),
            (color(0xb35e64), 0xdc322f),
            (color(0xb48f4a), 0xb58900),
            (color(0x4fa884), 0x859900),
            (color(0x5d8ec2), 0xcb4b16),
            (color(0x828bb8), 0x586e75),
            (color(0xb8db87), 0x859900),
            (color(0xe26a75), 0xdc322f),
            (color(0xe06c75), 0x2aa198),
        ],
    ),
    (
        "synthwave84",
        &[
            (chrome::TEXT, 0xffffff),
            (chrome::BACKGROUND, 0x262335),
            (chrome::SUBDUED, 0x848bbd),
            (chrome::CHROME, 0x262335),
            (chrome::SHEET, 0x1e1a29),
            (chrome::BAND, 0x2a2139),
            (chrome::BORDER, 0x495495),
            (color(0x8f9bb4), 0x848bbd),
            (chrome::LABEL, 0x848bbd),
            (chrome::SUCCESS, 0x72f1b8),
            (chrome::ERROR, 0xfe4450),
            (chrome::WARNING, 0xfede5d),
            (chrome::INFO, 0xff8b39),
            (color(0x9d7cd8), 0xff7edb),
            (color(0xf5a742), 0xff8b39),
            (color(0x7fd88f), 0x72f1b8),
            (color(0xfab283), 0x36f9f6),
            (color(0x56b6c2), 0xb084eb),
            (color(0xeeeeee), 0xffffff),
            (color(0x808080), 0x495495),
            (chrome::GOOD, 0x1a3a2a),
            (chrome::BAD, 0x3a1a2a),
            (color(0x5d1805), 0x262335),
            (color(0xe5c07b), 0x36f9f6),
            (color(0xb35e64), 0xfe4450),
            (color(0xb48f4a), 0xfede5d),
            (color(0x4fa884), 0x72f1b8),
            (color(0x5d8ec2), 0xff8b39),
            (color(0x828bb8), 0xb084eb),
            (color(0xb8db87), 0x97f1d8),
            (color(0xe26a75), 0xff5e5b),
            (color(0xe06c75), 0xffffff),
        ],
    ),
    (
        "tokyonight",
        &[
            (chrome::TEXT, 0xc8d3f5),
            (chrome::BACKGROUND, 0x1a1b26),
            (chrome::SUBDUED, 0x828bb8),
            (chrome::CHROME, 0x1a1b26),
            (chrome::SHEET, 0x1e2030),
            (chrome::BAND, 0x222436),
            (chrome::BORDER, 0x737aa2),
            (color(0x8f9bb4), 0x828bb8),
            (chrome::LABEL, 0x828bb8),
            (chrome::SUCCESS, 0xc3e88d),
            (chrome::ERROR, 0xff757f),
            (chrome::WARNING, 0xff966c),
            (chrome::INFO, 0x82aaff),
            (color(0x9d7cd8), 0xc099ff),
            (color(0xf5a742), 0xff966c),
            (color(0x7fd88f), 0xc3e88d),
            (color(0xfab283), 0x82aaff),
            (color(0x56b6c2), 0x86e1fc),
            (color(0xeeeeee), 0xc8d3f5),
            (color(0x808080), 0x828bb8),
            (color(0x5d1805), 0x1a1b26),
            (color(0xe5c07b), 0xffc777),
            (color(0xb35e64), 0xff757f),
            (color(0xb48f4a), 0xff966c),
            (color(0x4fa884), 0xc3e88d),
            (color(0x5d8ec2), 0x82aaff),
            (color(0xe06c75), 0xff757f),
        ],
    ),
    (
        "vercel",
        &[
            (chrome::TEXT, 0xededed),
            (chrome::BACKGROUND, 0x000000),
            (chrome::SUBDUED, 0x878787),
            (chrome::CHROME, 0x000000),
            (chrome::SHEET, 0x1a1a1a),
            (chrome::BAND, 0x292929),
            (chrome::BORDER, 0x1f1f1f),
            (color(0x8f9bb4), 0x878787),
            (chrome::LABEL, 0x878787),
            (chrome::SUCCESS, 0x46a758),
            (chrome::ERROR, 0xe5484d),
            (chrome::WARNING, 0xffb224),
            (chrome::INFO, 0x52a8ff),
            (color(0x9d7cd8), 0xbf7af0),
            (color(0xf5a742), 0xf75590),
            (color(0x7fd88f), 0x63c46d),
            (color(0xfab283), 0xededed),
            (color(0x56b6c2), 0x0ac7ac),
            (color(0xeeeeee), 0xededed),
            (color(0x808080), 0x454545),
            (chrome::GOOD, 0x0f2613),
            (chrome::BAD, 0x3c1618),
            (color(0x5d1805), 0x000000),
            (color(0xe5c07b), 0x0ac7ac),
            (color(0xb35e64), 0xe5484d),
            (color(0xb48f4a), 0xffb224),
            (color(0x4fa884), 0x46a758),
            (color(0x5d8ec2), 0x52a8ff),
            (color(0x828bb8), 0x878787),
            (color(0xb8db87), 0x63c46d),
            (color(0xe26a75), 0xff6166),
            (color(0xe06c75), 0x52a8ff),
        ],
    ),
    (
        "vesper",
        &[
            (chrome::TEXT, 0xffffff),
            (chrome::BACKGROUND, 0x101010),
            (chrome::SUBDUED, 0xa0a0a0),
            (chrome::CHROME, 0x101010),
            (chrome::SHEET, 0x101010),
            (chrome::BAND, 0x101010),
            (chrome::BORDER, 0x282828),
            (color(0x8f9bb4), 0xa0a0a0),
            (chrome::LABEL, 0xa0a0a0),
            (chrome::SUCCESS, 0x99ffe4),
            (chrome::ERROR, 0xff8080),
            (chrome::WARNING, 0xffc799),
            (chrome::INFO, 0xffc799),
            (color(0x9d7cd8), 0xffc799),
            (color(0xf5a742), 0xffffff),
            (color(0x7fd88f), 0xa0a0a0),
            (color(0xfab283), 0xffffff),
            (color(0x56b6c2), 0xa0a0a0),
            (color(0xeeeeee), 0xffffff),
            (color(0x808080), 0x65737e),
            (chrome::GOOD, 0x0d2818),
            (chrome::BAD, 0x281a1a),
            (color(0x5d1805), 0x101010),
            (color(0xe5c07b), 0xffc799),
            (color(0xb35e64), 0xff8080),
            (color(0xb48f4a), 0xffc799),
            (color(0x4fa884), 0x99ffe4),
            (color(0x5d8ec2), 0xffc799),
            (color(0x828bb8), 0xa0a0a0),
            (color(0xb8db87), 0x99ffe4),
            (color(0xe26a75), 0xff8080),
            (color(0xe06c75), 0xffffff),
        ],
    ),
    ("ycoding", &[]),
    (
        "zenburn",
        &[
            (chrome::TEXT, 0xdcdccc),
            (chrome::BACKGROUND, 0x3f3f3f),
            (chrome::SUBDUED, 0x9f9f9f),
            (chrome::CHROME, 0x3f3f3f),
            (chrome::SHEET, 0x4f4f4f),
            (chrome::BAND, 0x5f5f5f),
            (chrome::BORDER, 0x5f5f5f),
            (color(0x8f9bb4), 0x9f9f9f),
            (chrome::LABEL, 0x9f9f9f),
            (chrome::SUCCESS, 0x7f9f7f),
            (chrome::ERROR, 0xcc9393),
            (chrome::WARNING, 0xf0dfaf),
            (chrome::INFO, 0xdfaf8f),
            (color(0x9d7cd8), 0xf0dfaf),
            (color(0xf5a742), 0xdfaf8f),
            (color(0x7fd88f), 0x7f9f7f),
            (color(0xfab283), 0x8cd0d3),
            (color(0x56b6c2), 0x93e0e3),
            (color(0xeeeeee), 0xdcdccc),
            (color(0x808080), 0x9f9f9f),
            (chrome::GOOD, 0x4f5f4f),
            (chrome::BAD, 0x5f4f4f),
            (color(0x5d1805), 0x3f3f3f),
            (color(0xe5c07b), 0x93e0e3),
            (color(0xb35e64), 0xcc9393),
            (color(0xb48f4a), 0xf0dfaf),
            (color(0x4fa884), 0x7f9f7f),
            (color(0x5d8ec2), 0xdfaf8f),
            (color(0x828bb8), 0x93e0e3),
            (color(0xb8db87), 0x8fb28f),
            (color(0xe26a75), 0xdca3a3),
            (color(0xe06c75), 0xdcdccc),
        ],
    ),
];

const LIGHT_SYNTAX: &[(&str, [u32; 19])] = &[
    (
        "aura",
        [
            0x6d6d6d, 0xf694ff, 0xa277ff, 0xa277ff, 0x61ffca, 0x9dff65, 0xa277ff, 0xf694ff,
            0xedecee, 0xa277ff, 0xa277ff, 0xffca85, 0xa277ff, 0x6d6d6d, 0x61ffca, 0xf694ff,
            0xa277ff, 0xedecee, 0x6d6d6d,
        ],
    ),
    (
        "ayu",
        [
            0xacb6bf, 0xff8f40, 0xffb454, 0x59c2ff, 0xaad94c, 0xd2a6ff, 0xe6b673, 0xf29668,
            0xbfbdb6, 0xd2a6ff, 0xffb454, 0xe6b673, 0x59c2ff, 0xe6b673, 0xaad94c, 0x59c2ff,
            0x39bae6, 0xbfbdb6, 0x565b66,
        ],
    ),
    (
        "carbonfox",
        [
            0x6f6f6f, 0x6929c4, 0x0043ce, 0x161616, 0x198038, 0x007d79, 0x007d79, 0x525252,
            0x161616, 0x0043ce, 0x000000, 0x6929c4, 0x0072c3, 0x6f6f6f, 0x198038, 0x0043ce,
            0x0072c3, 0x525252, 0xdcdcdc,
        ],
    ),
    (
        "catppuccin",
        [
            0x7c7f93, 0x8839ef, 0x1e66f5, 0xd20f39, 0x40a02b, 0xfe640b, 0xdf8e1d, 0x04a5e5,
            0x4c4f69, 0x8839ef, 0xfe640b, 0xdf8e1d, 0x1e66f5, 0xdf8e1d, 0x40a02b, 0x1e66f5,
            0x04a5e5, 0x4c4f69, 0x6c6f85,
        ],
    ),
    (
        "catppuccin-frappe",
        [
            0x949cb8, 0xca9ee6, 0x8da4e2, 0xe78284, 0xa6d189, 0xef9f76, 0xe5c890, 0x99d1db,
            0xc6d0f5, 0xca9ee6, 0xef9f76, 0xe5c890, 0x8da4e2, 0xe5c890, 0xa6d189, 0x8da4e2,
            0x99d1db, 0xc6d0f5, 0xa5adce,
        ],
    ),
    (
        "catppuccin-macchiato",
        [
            0x939ab7, 0xc6a0f6, 0x8aadf4, 0xed8796, 0xa6da95, 0xf5a97f, 0xeed49f, 0x91d7e3,
            0xcad3f5, 0xc6a0f6, 0xf5a97f, 0xeed49f, 0x8aadf4, 0xeed49f, 0xa6da95, 0x8aadf4,
            0x91d7e3, 0xcad3f5, 0xa5adcb,
        ],
    ),
    (
        "cobalt2",
        [
            0x5c6b7d, 0xff5722, 0xff9800, 0x193549, 0x4caf50, 0xe91e63, 0x00acc1, 0xff5722,
            0x193549, 0xff9800, 0xe91e63, 0xff5722, 0x0066cc, 0x5c6b7d, 0x4caf50, 0x0066cc,
            0x00acc1, 0x193549, 0xd3dae3,
        ],
    ),
    (
        "cursor",
        [
            0x141414, 0xb3003f, 0xdb704b, 0x141414, 0x9e94d5, 0xb8448b, 0x206595, 0x141414,
            0x141414, 0x206595, 0x141414, 0x141414, 0x141414, 0x141414, 0x1f8a65, 0x206595,
            0x141414, 0x141414, 0x141414,
        ],
    ),
    (
        "dracula",
        [
            0x6272a4, 0xff79c6, 0x50fa7b, 0x282a36, 0xf1fa8c, 0xbd93f9, 0x8be9fd, 0xff79c6,
            0x282a36, 0xbd93f9, 0xffb86c, 0xf1fa8c, 0xbd93f9, 0x6272a4, 0x50fa7b, 0x8be9fd,
            0xff79c6, 0x282a36, 0x6272a4,
        ],
    ),
    (
        "everforest",
        [
            0xa6b0a0, 0xdf69ba, 0x8da101, 0xf85552, 0x8da101, 0xf57d26, 0xdfa000, 0x35a77c,
            0x5c6a72, 0xdf69ba, 0xf57d26, 0xdfa000, 0x8da101, 0xdfa000, 0x8da101, 0x8da101,
            0x35a77c, 0x5c6a72, 0xa6b0a0,
        ],
    ),
    (
        "flexoki",
        [
            0x6f6e69, 0x66800b, 0xbc5215, 0x205ea6, 0x24837b, 0x5e409d, 0xad8301, 0x6f6e69,
            0x6f6e69, 0x5e409d, 0xbc5215, 0xad8301, 0xbc5215, 0xad8301, 0x24837b, 0x205ea6,
            0x24837b, 0x100f0f, 0x6f6e69,
        ],
    ),
    (
        "github",
        [
            0x57606a, 0xcf222e, 0x8250df, 0xbc4c00, 0x0969da, 0x1b7c83, 0xbc4c00, 0xcf222e,
            0x24292f, 0x0969da, 0xbc4c00, 0x9a6700, 0x0969da, 0x57606a, 0xbf3989, 0x0969da,
            0x1b7c83, 0x24292f, 0xd0d7de,
        ],
    ),
    (
        "gruvbox",
        [
            0x7c6f64, 0x9d0006, 0x79740e, 0x076678, 0xb57614, 0x8f3f71, 0x427b58, 0xaf3a03,
            0x3c3836, 0x076678, 0xaf3a03, 0x8f3f71, 0x076678, 0x7c6f64, 0xb57614, 0x427b58,
            0x79740e, 0x3c3836, 0x7c6f64,
        ],
    ),
    (
        "high-contrast",
        [
            0xd8d9ed, 0xe2c7ff, 0xb7cdff, 0xffb4a1, 0x70ffb0, 0xffdb82, 0xffdb82, 0xa3fff2,
            0xffffff, 0xacd4ff, 0xffffff, 0xffdb82, 0xb7cdff, 0xd8d9ed, 0x70ffb0, 0xacd4ff,
            0xa3fff2, 0xffffff, 0xd8d9ed,
        ],
    ),
    (
        "kanagawa",
        [
            0x9e9389, 0x957fb8, 0x2d4f67, 0x54433a, 0x98bb6c, 0xd7a657, 0xc38d9d, 0xd27e99,
            0x54433a, 0x957fb8, 0xd7a657, 0xc38d9d, 0x2d4f67, 0x9e9389, 0x98bb6c, 0x2d4f67,
            0x76946a, 0x54433a, 0x9e9389,
        ],
    ),
    (
        "lucent-orng",
        [
            0x8a8a8a, 0xec5b2b, 0xc94d24, 0xd1383d, 0x0062d1, 0xec5b2b, 0xb0851f, 0x318795,
            0x1a1a1a, 0xec5b2b, 0xec5b2b, 0xb0851f, 0xec5b2b, 0xb0851f, 0x0062d1, 0xec5b2b,
            0x318795, 0x1a1a1a, 0x8a8a8a,
        ],
    ),
    (
        "material",
        [
            0x90a4ae, 0x7c4dff, 0x6182b8, 0x263238, 0x91b859, 0xf4511e, 0xffb300, 0x39adb5,
            0x263238, 0x6182b8, 0xf4511e, 0xffb300, 0x6182b8, 0x90a4ae, 0x91b859, 0x39adb5,
            0x7c4dff, 0x263238, 0xe0e0e0,
        ],
    ),
    (
        "matrix",
        [
            0x748476, 0xc770ff, 0x30b3ff, 0x203022, 0x1cc24b, 0xffa83d, 0xe6ff57, 0x24f6d9,
            0x203022, 0x24f6d9, 0xe6ff57, 0xffa83d, 0x30b3ff, 0x748476, 0x1cc24b, 0x30b3ff,
            0x24f6d9, 0x203022, 0x748476,
        ],
    ),
    (
        "mercury",
        [
            0x70707d, 0x465bd1, 0x5266eb, 0x007f95, 0x036e43, 0xa44200, 0x007f95, 0x465bd1,
            0x363644, 0x1e1e2a, 0x1e1e2a, 0xa44200, 0x1e1e2a, 0x70707d, 0x036e43, 0x465bd1,
            0x5266eb, 0x363644, 0x707393,
        ],
    ),
    (
        "monochrome",
        [
            0xbcbcbc, 0xf0f0f0, 0xf2f2f2, 0xffffff, 0xffffff, 0xeeeeee, 0xeeeeee, 0xfafafa,
            0xffffff, 0xf6f6f6, 0xffffff, 0xeeeeee, 0xf2f2f2, 0xbcbcbc, 0xffffff, 0xf6f6f6,
            0xfafafa, 0xffffff, 0xbcbcbc,
        ],
    ),
    (
        "monokai",
        [
            0x75715e, 0xf92672, 0xa6e22e, 0x272822, 0xfd971f, 0xae81ff, 0x66d9ef, 0xf92672,
            0x272822, 0xf92672, 0xfd971f, 0xfd971f, 0x66d9ef, 0x75715e, 0xa6e22e, 0x66d9ef,
            0xae81ff, 0x272822, 0x75715e,
        ],
    ),
    (
        "nightowl",
        [
            0x637777, 0xc792ea, 0x82aaff, 0xd6deeb, 0xecc48d, 0xf78c6c, 0xc5e478, 0x7fdbca,
            0xd6deeb, 0x82aaff, 0xecc48d, 0xc792ea, 0x82aaff, 0x5f7e97, 0xc5e478, 0x7fdbca,
            0x82aaff, 0xd6deeb, 0x5f7e97,
        ],
    ),
    (
        "nord",
        [
            0x4c566a, 0x81a1c1, 0x88c0d0, 0x8fbcbb, 0xa3be8c, 0xb48ead, 0x8fbcbb, 0x81a1c1,
            0x2e3440, 0x5e81ac, 0xebcb8b, 0xd08770, 0x5e81ac, 0x4c566a, 0xa3be8c, 0x81a1c1,
            0x8fbcbb, 0x2e3440, 0x4c566a,
        ],
    ),
    (
        "one-dark",
        [
            0xa0a1a7, 0xa626a4, 0x4078f2, 0xe45649, 0x50a14f, 0x986801, 0xc18401, 0x0184bc,
            0x383a42, 0xa626a4, 0x986801, 0xc18401, 0x4078f2, 0xa0a1a7, 0x50a14f, 0x4078f2,
            0x0184bc, 0x383a42, 0xa0a1a7,
        ],
    ),
    (
        "one-dark-pro",
        [
            0xa0a1a7, 0xa626a4, 0x4078f2, 0xca1243, 0x50a14f, 0xd75f00, 0xc18401, 0x0184bc,
            0x383a42, 0xca1243, 0xd75f00, 0xa626a4, 0xc18401, 0xa0a1a7, 0x50a14f, 0xa626a4,
            0x4078f2, 0x383a42, 0xa0a1a7,
        ],
    ),
    (
        "orng",
        [
            0x8a8a8a, 0xec5b2b, 0xc94d24, 0xd1383d, 0x0062d1, 0xec5b2b, 0xb0851f, 0x318795,
            0x1a1a1a, 0xec5b2b, 0xec5b2b, 0xb0851f, 0xec5b2b, 0xb0851f, 0x0062d1, 0xec5b2b,
            0x318795, 0x1a1a1a, 0x8a8a8a,
        ],
    ),
    (
        "osaka-jade",
        [
            0x53685b, 0x1faa90, 0x3d7560, 0x111c18, 0x3d7a52, 0xa8527a, 0x3d7a52, 0xb5a020,
            0x111c18, 0x1faa90, 0x111c18, 0xa8527a, 0x1faa90, 0x53685b, 0x3d7a52, 0x1faa90,
            0x3d7a52, 0x111c18, 0x53685b,
        ],
    ),
    (
        "palenight",
        [
            0x8796b0, 0xa854f2, 0x4976eb, 0x292d3e, 0x91b859, 0xf4511e, 0xffb300, 0x00acc1,
            0x292d3e, 0xa854f2, 0xf4511e, 0xffb300, 0x4976eb, 0x8796b0, 0x91b859, 0x4976eb,
            0x00acc1, 0x292d3e, 0x8796b0,
        ],
    ),
    (
        "rosepine",
        [
            0x9893a5, 0x286983, 0xd7827e, 0x575279, 0xea9d34, 0x907aa9, 0x56949f, 0x797593,
            0x797593, 0x907aa9, 0xb4637a, 0xea9d34, 0x31748f, 0x9893a5, 0x286983, 0x31748f,
            0xd7827e, 0x575279, 0xdfdad9,
        ],
    ),
    (
        "solarized",
        [
            0x93a1a1, 0x859900, 0x268bd2, 0x2aa198, 0x2aa198, 0xd33682, 0xb58900, 0x859900,
            0x657b83, 0x268bd2, 0xcb4b16, 0xb58900, 0x268bd2, 0x93a1a1, 0x859900, 0x2aa198,
            0x6c71c4, 0x657b83, 0x93a1a1,
        ],
    ),
    (
        "synthwave84",
        [
            0x5c5c8a, 0xe91e63, 0xff5722, 0x262335, 0xff9800, 0x9c27b0, 0x00bcd4, 0xe91e63,
            0x262335, 0xe91e63, 0xff5722, 0xff9800, 0x00bcd4, 0x5c5c8a, 0x4caf50, 0x00bcd4,
            0x9c27b0, 0x262335, 0xe0e0e0,
        ],
    ),
    (
        "tokyonight",
        [
            0x8990a3, 0x9854f1, 0x2e7de9, 0xf52a65, 0x587539, 0xb15c00, 0x8c6c3e, 0x007197,
            0x3760bf, 0x9854f1, 0xb15c00, 0x8c6c3e, 0x2e7de9, 0x8c6c3e, 0x587539, 0x2e7de9,
            0x007197, 0x3760bf, 0x8990a3,
        ],
    ),
    (
        "vercel",
        [
            0x888888, 0xe93d82, 0x8e4ec6, 0x0070f3, 0x46a758, 0xffb224, 0x12a594, 0xe93d82,
            0x171717, 0x8e4ec6, 0xe93d82, 0xffb224, 0x171717, 0x666666, 0x46a758, 0x0070f3,
            0x12a594, 0x171717, 0x999999,
        ],
    ),
    (
        "vesper",
        [
            0x8b8b8b, 0xa0a0a0, 0xffc799, 0x101010, 0x99ffe4, 0xffc799, 0xffc799, 0xa0a0a0,
            0x101010, 0xffc799, 0x101010, 0x101010, 0x101010, 0x101010, 0xa0a0a0, 0xffc799,
            0xa0a0a0, 0x101010, 0x65737e,
        ],
    ),
    (
        "ycoding",
        [
            0x5a5d72, 0x5d4384, 0x004ac6, 0x943700, 0x245c3e, 0x92400e, 0x92400e, 0x1f6059,
            0x1b1c19, 0x2b5a84, 0x191927, 0x92400e, 0x004ac6, 0x5a5d72, 0x245c3e, 0x2b5a84,
            0x1f6059, 0x1b1c19, 0x5a5d72,
        ],
    ),
    (
        "zenburn",
        [
            0x5f7f5f, 0x8f8f5f, 0x5f7f8f, 0x3f3f3f, 0x8f5f5f, 0x5f8f5f, 0x5f8f8f, 0x8f8f5f,
            0x3f3f3f, 0x8f8f5f, 0x8f7f5f, 0x8f8f5f, 0x5f7f8f, 0x6f6f6f, 0x5f8f5f, 0x5f7f8f,
            0x5f8f8f, 0x3f3f3f, 0x6f6f6f,
        ],
    ),
];

const SYNTAX: &[(&str, [u32; 19])] = &[
    (
        "aura",
        [
            0x6d6d6d, 0xf694ff, 0xa277ff, 0xa277ff, 0x61ffca, 0x9dff65, 0xa277ff, 0xf694ff,
            0xedecee, 0xa277ff, 0xa277ff, 0xffca85, 0xa277ff, 0x6d6d6d, 0x61ffca, 0xf694ff,
            0xa277ff, 0xedecee, 0x6d6d6d,
        ],
    ),
    (
        "ayu",
        [
            0xacb6bf, 0xff8f40, 0xffb454, 0x59c2ff, 0xaad94c, 0xd2a6ff, 0xe6b673, 0xf29668,
            0xbfbdb6, 0xd2a6ff, 0xffb454, 0xe6b673, 0x59c2ff, 0xe6b673, 0xaad94c, 0x59c2ff,
            0x39bae6, 0xbfbdb6, 0x565b66,
        ],
    ),
    (
        "carbonfox",
        [
            0x7d848f, 0xbe95ff, 0x8cb6ff, 0xdfdfe0, 0x25be6a, 0x3ddbd9, 0x08bdba, 0xa9afbc,
            0xa9afbc, 0x8cb6ff, 0xffffff, 0xbe95ff, 0x33b1ff, 0x7d848f, 0x25be6a, 0x78a9ff,
            0x33b1ff, 0xa9afbc, 0x303030,
        ],
    ),
    (
        "catppuccin",
        [
            0x9399b2, 0xcba6f7, 0x89b4fa, 0xf38ba8, 0xa6e3a1, 0xfab387, 0xf9e2af, 0x89dceb,
            0xcdd6f4, 0xcba6f7, 0xfab387, 0xf9e2af, 0x89b4fa, 0xf9e2af, 0xa6e3a1, 0x89b4fa,
            0x89dceb, 0xcdd6f4, 0xa6adc8,
        ],
    ),
    (
        "catppuccin-frappe",
        [
            0x949cb8, 0xca9ee6, 0x8da4e2, 0xe78284, 0xa6d189, 0xef9f76, 0xe5c890, 0x99d1db,
            0xc6d0f5, 0xca9ee6, 0xef9f76, 0xe5c890, 0x8da4e2, 0xe5c890, 0xa6d189, 0x8da4e2,
            0x99d1db, 0xc6d0f5, 0xa5adce,
        ],
    ),
    (
        "catppuccin-macchiato",
        [
            0x939ab7, 0xc6a0f6, 0x8aadf4, 0xed8796, 0xa6da95, 0xf5a97f, 0xeed49f, 0x91d7e3,
            0xcad3f5, 0xc6a0f6, 0xf5a97f, 0xeed49f, 0x8aadf4, 0xeed49f, 0xa6da95, 0x8aadf4,
            0x91d7e3, 0xcad3f5, 0xa5adcb,
        ],
    ),
    (
        "cobalt2",
        [
            0x0088ff, 0xff9d00, 0xffc600, 0xffffff, 0x9eff80, 0xff628c, 0x2affdf, 0xff9d00,
            0xffffff, 0xffc600, 0xff628c, 0xff9d00, 0x0088ff, 0xadb7c9, 0x9eff80, 0x0088ff,
            0x2affdf, 0xffffff, 0x2d5a7b,
        ],
    ),
    (
        "cursor",
        [
            0xe4e4e4, 0x82d2ce, 0xefb080, 0xe4e4e4, 0xe394dc, 0xf8c762, 0xefb080, 0xe4e4e4,
            0xe4e4e4, 0xaaa0fa, 0xf8c762, 0x82d2ce, 0xe4e4e4, 0xe4e4e4, 0xe394dc, 0x82d2ce,
            0x81a1c1, 0xe4e4e4, 0xe4e4e4,
        ],
    ),
    (
        "dracula",
        [
            0x6272a4, 0xff79c6, 0x50fa7b, 0xf8f8f2, 0xf1fa8c, 0xbd93f9, 0x8be9fd, 0xff79c6,
            0xf8f8f2, 0xbd93f9, 0xffb86c, 0xf1fa8c, 0xbd93f9, 0x6272a4, 0x50fa7b, 0x8be9fd,
            0xff79c6, 0xf8f8f2, 0x6272a4,
        ],
    ),
    (
        "everforest",
        [
            0x7a8478, 0xd699b6, 0xa7c080, 0xe67e80, 0xa7c080, 0xe69875, 0xdbbc7f, 0x83c092,
            0xd3c6aa, 0xd699b6, 0xe69875, 0xdbbc7f, 0xa7c080, 0xdbbc7f, 0xa7c080, 0xa7c080,
            0x83c092, 0xd3c6aa, 0x7a8478,
        ],
    ),
    (
        "flexoki",
        [
            0x6f6e69, 0x879a39, 0xda702c, 0x4385be, 0x3aa99f, 0x8b7ec8, 0xd0a215, 0xb7b5ac,
            0xb7b5ac, 0x8b7ec8, 0xda702c, 0xd0a215, 0xda702c, 0xd0a215, 0x3aa99f, 0x4385be,
            0x3aa99f, 0xcecdc3, 0x6f6e69,
        ],
    ),
    (
        "github",
        [
            0x8b949e, 0xff7b72, 0xbc8cff, 0xd29922, 0x39c5cf, 0x58a6ff, 0xd29922, 0xff7b72,
            0xc9d1d9, 0x58a6ff, 0xd29922, 0xe3b341, 0x58a6ff, 0x8b949e, 0xff7b72, 0x58a6ff,
            0x39c5cf, 0xc9d1d9, 0x30363d,
        ],
    ),
    (
        "gruvbox",
        [
            0x928374, 0xfb4934, 0xb8bb26, 0x83a598, 0xfabd2f, 0xd3869b, 0x8ec07c, 0xfe8019,
            0xebdbb2, 0x83a598, 0xfe8019, 0xd3869b, 0x83a598, 0x928374, 0xfabd2f, 0x8ec07c,
            0xb8bb26, 0xebdbb2, 0x928374,
        ],
    ),
    (
        "high-contrast",
        [
            0xd8d9ed, 0xe2c7ff, 0xb7cdff, 0xffb4a1, 0x70ffb0, 0xffdb82, 0xffdb82, 0xa3fff2,
            0xffffff, 0xacd4ff, 0xffffff, 0xffdb82, 0xb7cdff, 0xd8d9ed, 0x70ffb0, 0xacd4ff,
            0xa3fff2, 0xffffff, 0xd8d9ed,
        ],
    ),
    (
        "kanagawa",
        [
            0x727169, 0x957fb8, 0x7e9cd8, 0xdcd7ba, 0x98bb6c, 0xd7a657, 0xc38d9d, 0xd27e99,
            0xdcd7ba, 0x957fb8, 0xd7a657, 0xc38d9d, 0x7e9cd8, 0x727169, 0x98bb6c, 0x7e9cd8,
            0x76946a, 0xdcd7ba, 0x727169,
        ],
    ),
    (
        "lucent-orng",
        [
            0x808080, 0xec5b2b, 0xee7948, 0xe06c75, 0x6ba1e6, 0xfff7f1, 0xe5c07b, 0x56b6c2,
            0xeeeeee, 0xec5b2b, 0xee7948, 0xe5c07b, 0xec5b2b, 0xfff7f1, 0x6ba1e6, 0xec5b2b,
            0x56b6c2, 0xeeeeee, 0x808080,
        ],
    ),
    (
        "material",
        [
            0x546e7a, 0xc792ea, 0x82aaff, 0xeeffff, 0xc3e88d, 0xffcb6b, 0xffcb6b, 0x89ddff,
            0xeeffff, 0x82aaff, 0xffcb6b, 0xffcb6b, 0x82aaff, 0x546e7a, 0xc3e88d, 0x89ddff,
            0xc792ea, 0xeeffff, 0x37474f,
        ],
    ),
    (
        "matrix",
        [
            0x8ca391, 0xc770ff, 0x30b3ff, 0x62ff94, 0x1cc24b, 0xffa83d, 0xe6ff57, 0x24f6d9,
            0x62ff94, 0x00efff, 0xe6ff57, 0xffa83d, 0x30b3ff, 0x8ca391, 0x1cc24b, 0x30b3ff,
            0x24f6d9, 0x62ff94, 0x8ca391,
        ],
    ),
    (
        "mercury",
        [
            0x9d9da8, 0x8da4f5, 0x8da4f5, 0x77becf, 0x77c599, 0xfc9b6f, 0x77becf, 0x8da4f5,
            0xdddde5, 0xffffff, 0xf4f5f9, 0xfc9b6f, 0xffffff, 0x9d9da8, 0x77c599, 0x8da4f5,
            0xa7b6f8, 0xdddde5, 0xb4b7c8,
        ],
    ),
    (
        "monochrome",
        [
            0xbcbcbc, 0xf0f0f0, 0xf2f2f2, 0xffffff, 0xffffff, 0xeeeeee, 0xeeeeee, 0xfafafa,
            0xffffff, 0xf6f6f6, 0xffffff, 0xeeeeee, 0xf2f2f2, 0xbcbcbc, 0xffffff, 0xf6f6f6,
            0xfafafa, 0xffffff, 0xbcbcbc,
        ],
    ),
    (
        "monokai",
        [
            0x75715e, 0xf92672, 0xa6e22e, 0xf8f8f2, 0xe6db74, 0xae81ff, 0x66d9ef, 0xf92672,
            0xf8f8f2, 0xf92672, 0xfd971f, 0xe6db74, 0x66d9ef, 0x75715e, 0xa6e22e, 0x66d9ef,
            0xae81ff, 0xf8f8f2, 0x75715e,
        ],
    ),
    (
        "nightowl",
        [
            0x637777, 0xc792ea, 0x82aaff, 0xd6deeb, 0xecc48d, 0xf78c6c, 0xc5e478, 0x7fdbca,
            0xd6deeb, 0x82aaff, 0xecc48d, 0xc792ea, 0x82aaff, 0x5f7e97, 0xc5e478, 0x7fdbca,
            0x82aaff, 0xd6deeb, 0x5f7e97,
        ],
    ),
    (
        "nord",
        [
            0x8b95a7, 0x81a1c1, 0x88c0d0, 0x8fbcbb, 0xa3be8c, 0xb48ead, 0x8fbcbb, 0x81a1c1,
            0xd8dee9, 0x88c0d0, 0xebcb8b, 0xd08770, 0x88c0d0, 0x8b95a7, 0xa3be8c, 0x81a1c1,
            0x8fbcbb, 0xd8dee9, 0x8b95a7,
        ],
    ),
    (
        "one-dark",
        [
            0x5c6370, 0xc678dd, 0x61afef, 0xe06c75, 0x98c379, 0xd19a66, 0xe5c07b, 0x56b6c2,
            0xabb2bf, 0xc678dd, 0xd19a66, 0xe5c07b, 0x61afef, 0x5c6370, 0x98c379, 0x61afef,
            0x56b6c2, 0xabb2bf, 0x5c6370,
        ],
    ),
    (
        "one-dark-pro",
        [
            0x7f848e, 0xc678dd, 0x61afef, 0xe06c75, 0x98c379, 0xd19a66, 0xe5c07b, 0x56b6c2,
            0xabb2bf, 0xe06c75, 0xd19a66, 0xc678dd, 0xe5c07b, 0x7f848e, 0x98c379, 0xc678dd,
            0x61afef, 0xabb2bf, 0x7f848e,
        ],
    ),
    (
        "orng",
        [
            0x808080, 0xec5b2b, 0xee7948, 0xe06c75, 0x6ba1e6, 0xfff7f1, 0xe5c07b, 0x56b6c2,
            0xeeeeee, 0xec5b2b, 0xee7948, 0xe5c07b, 0xec5b2b, 0xfff7f1, 0x6ba1e6, 0xec5b2b,
            0x56b6c2, 0xeeeeee, 0x808080,
        ],
    ),
    (
        "osaka-jade",
        [
            0x53685b, 0x2dd5b7, 0x509475, 0xc1c497, 0x63b07a, 0xd2689c, 0x549e6a, 0x459451,
            0xc1c497, 0x2dd5b7, 0xc1c497, 0xd2689c, 0x2dd5b7, 0x53685b, 0x63b07a, 0x8cd3cb,
            0x549e6a, 0xc1c497, 0x53685b,
        ],
    ),
    (
        "palenight",
        [
            0x676e95, 0xc792ea, 0x82aaff, 0xa6accd, 0xc3e88d, 0xf78c6c, 0xffcb6b, 0x89ddff,
            0xa6accd, 0xc792ea, 0xf78c6c, 0xffcb6b, 0x82aaff, 0x676e95, 0xc3e88d, 0x82aaff,
            0x89ddff, 0xa6accd, 0x676e95,
        ],
    ),
    (
        "rosepine",
        [
            0x6e6a86, 0x31748f, 0xebbcba, 0xe0def4, 0xf6c177, 0xc4a7e7, 0x9ccfd8, 0x908caa,
            0x908caa, 0xc4a7e7, 0xeb6f92, 0xf6c177, 0x9ccfd8, 0x6e6a86, 0x31748f, 0x9ccfd8,
            0xebbcba, 0xe0def4, 0x403d52,
        ],
    ),
    (
        "solarized",
        [
            0x586e75, 0x859900, 0x268bd2, 0x2aa198, 0x2aa198, 0xd33682, 0xb58900, 0x859900,
            0x839496, 0x268bd2, 0xcb4b16, 0xb58900, 0x268bd2, 0x586e75, 0x859900, 0x2aa198,
            0x6c71c4, 0x839496, 0x586e75,
        ],
    ),
    (
        "synthwave84",
        [
            0x848bbd, 0xff7edb, 0xff8b39, 0xffffff, 0xfede5d, 0xb084eb, 0x36f9f6, 0xff7edb,
            0xffffff, 0xff7edb, 0xff8b39, 0xfede5d, 0x36f9f6, 0x848bbd, 0x72f1b8, 0x36f9f6,
            0xb084eb, 0xffffff, 0x495495,
        ],
    ),
    (
        "tokyonight",
        [
            0x828bb8, 0xc099ff, 0x82aaff, 0xff757f, 0xc3e88d, 0xff966c, 0xffc777, 0x86e1fc,
            0xc8d3f5, 0xc099ff, 0xff966c, 0xffc777, 0x82aaff, 0xffc777, 0xc3e88d, 0x82aaff,
            0x86e1fc, 0xc8d3f5, 0x828bb8,
        ],
    ),
    (
        "vercel",
        [
            0x878787, 0xf75590, 0xbf7af0, 0x52a8ff, 0x63c46d, 0xf2a700, 0x0ac7ac, 0xf75590,
            0xededed, 0xbf7af0, 0xf75590, 0xf2a700, 0xededed, 0x878787, 0x63c46d, 0x52a8ff,
            0x0ac7ac, 0xededed, 0x454545,
        ],
    ),
    (
        "vesper",
        [
            0x8b8b8b, 0xa0a0a0, 0xffc799, 0xffffff, 0x99ffe4, 0xffc799, 0xffc799, 0xa0a0a0,
            0xffffff, 0xffc799, 0xffffff, 0xffffff, 0xffffff, 0xffffff, 0xa0a0a0, 0xffc799,
            0xa0a0a0, 0xffffff, 0x65737e,
        ],
    ),
    (
        "ycoding",
        [
            0x9899ac, 0xcdb5f4, 0xadc6ff, 0xffb4a1, 0x73e3bd, 0xf6c36b, 0xf6c36b, 0x8adad0,
            0xe0e2ed, 0x9cc5e8, 0xf2f2fa, 0xf6c36b, 0xadc6ff, 0x9899ac, 0x73e3bd, 0x9cc5e8,
            0x8adad0, 0xe0e2ed, 0x9899ac,
        ],
    ),
    (
        "zenburn",
        [
            0x7f9f7f, 0xf0dfaf, 0x8cd0d3, 0xdcdccc, 0xcc9393, 0x8fb28f, 0x93e0e3, 0xf0dfaf,
            0xdcdccc, 0xf0dfaf, 0xdfaf8f, 0xe0cf9f, 0x8cd0d3, 0x9f9f9f, 0x7f9f7f, 0x8cd0d3,
            0x93e0e3, 0xdcdccc, 0x9f9f9f,
        ],
    ),
];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terminal::{Ink, Line};

    #[test]
    fn design_md_tokens_match_the_ycoding_theme() {
        let design = include_str!("../DESIGN.md");
        let front = design
            .strip_prefix("---\n")
            .and_then(|rest| rest.split("\n---\n").next())
            .expect("apps/tui/DESIGN.md front matter");
        let token = |name: &str| {
            let hex = front
                .lines()
                .find_map(|line| {
                    line.trim()
                        .strip_prefix(&format!("{name}: \"#"))?
                        .strip_suffix('"')
                })
                .unwrap_or_else(|| panic!("missing color token {name}"));
            color(u32::from_str_radix(hex, 16).unwrap())
        };
        let roles = [
            ("desk", chrome::BACKGROUND),
            ("chrome", chrome::CHROME),
            ("sheet", chrome::SHEET),
            ("selected", chrome::SELECTED),
            ("hairline", chrome::BORDER),
            ("ink", chrome::TEXT),
            ("ink-muted", chrome::SUBDUED),
            ("ink-label", chrome::LABEL),
            ("active", chrome::ACTIVE),
            ("info", chrome::INFO),
            ("sage", chrome::SUCCESS),
            ("tool", chrome::TOOL),
            ("terracotta", chrome::ERROR),
            ("amber", chrome::WARNING),
            ("terracotta-soft", chrome::BAD),
            ("sage-soft", chrome::GOOD),
            ("recess", chrome::BAND),
            ("note", chrome::NOTE),
            ("raised", chrome::RAISED),
            ("trace", chrome::TRACE),
            ("function", chrome::FUNCTION),
            ("code", chrome::CODE),
            ("bar", chrome::BAR),
            ("shadow", chrome::SHADOW),
            ("note-line", chrome::NOTE_LINE),
            ("note-tone", chrome::NOTE_TONE),
            ("tool-line", chrome::TOOL_LINE),
            ("info-tone", chrome::INFO_TONE),
            ("tool-tone", chrome::TOOL_TONE),
            ("warning-tone", chrome::WARNING_TONE),
            ("focus-edge", chrome::FOCUS_EDGE),
            ("sun", chrome::SUN),
            ("ridge", chrome::RIDGE),
            ("peak", chrome::PEAK),
            ("sky", chrome::SKY),
            ("prompt", chrome::PROMPT),
            ("prompt-label", chrome::PROMPT_LABEL),
            ("prompt-text", chrome::PROMPT_TEXT),
            ("prompt-time", chrome::PROMPT_TIME),
            ("prompt-dot", chrome::PROMPT_DOT),
            ("prompt-edge", chrome::PROMPT_EDGE),
            ("prompt-hover", chrome::PROMPT_HOVER),
            ("prompt-selected", chrome::PROMPT_SELECTED),
            ("body", chrome::BODY),
            ("edge", chrome::EDGE),
            ("sheet", crate::dialog::PANEL),
            ("active", crate::dialog::FOCUSED),
            ("on-active", crate::dialog::FOCUSED_TEXT),
            ("on-terracotta", chrome::DESTRUCTIVE_TEXT),
            ("hairline-strong", chrome::SEPARATOR),
            ("sage-soft", crate::message::ADDED_GUTTER),
            ("terracotta-soft", crate::message::REMOVED_GUTTER),
        ];
        for (name, dark) in roles {
            assert_eq!(token(&format!("{name}-dark")), dark.dark(), "{name}-dark");
            assert_eq!(token(name), daylight(dark), "{name}");
            for (suffix, table) in [("contrast", CONTRAST), ("mono", MONOCHROME)] {
                let value = table.iter().find(|(role, _)| *role == dark).unwrap().1;
                assert_eq!(
                    token(&format!("{name}-{suffix}")),
                    color(value),
                    "{name}-{suffix}"
                );
            }
        }
        let luminance = |value: Color| {
            let Color::Rgb { r, g, b } = value else {
                panic!("non-rgb token")
            };
            let channel = |c: u8| {
                let c = f64::from(c) / 255.0;
                if c <= 0.03928 {
                    c / 12.92
                } else {
                    ((c + 0.055) / 1.055).powf(2.4)
                }
            };
            0.2126 * channel(r) + 0.7152 * channel(g) + 0.0722 * channel(b)
        };
        let contrast = |a: Color, b: Color| {
            let (a, b) = (luminance(a), luminance(b));
            (a.max(b) + 0.05) / (a.min(b) + 0.05)
        };
        for suffix in ["", "-dark", "-contrast", "-mono"] {
            let get = |name: &str| token(&format!("{name}{suffix}"));
            for plane in ["prompt", "prompt-selected", "prompt-hover"] {
                for ink in ["prompt-label", "prompt-text", "prompt-time"] {
                    assert!(
                        contrast(get(ink), get(plane)) >= 4.5,
                        "{ink}{suffix} on {plane}"
                    );
                }
                assert!(contrast(get("prompt-edge"), get(plane)) >= 3.0);
            }
            for ink in ["ink", "ink-muted", "info"] {
                assert!(contrast(get(ink), get("prompt")) >= 4.5);
            }
            for plane in ["desk", "sheet", "raised", "recess", "chrome"] {
                for ink in [
                    "ink",
                    "ink-muted",
                    "ink-label",
                    "info",
                    "terracotta",
                    "sage",
                    "amber",
                ] {
                    let ratio = contrast(get(ink), get(plane));
                    assert!(ratio >= 4.5, "{ink}{suffix} on {plane}{suffix}: {ratio:.2}");
                }
            }
            for plane in ["desk", "sheet", "raised", "recess", "chrome"] {
                assert!(contrast(get("active"), get(plane)) >= 3.0);
                let ratio = contrast(get("hairline-strong"), get(plane));
                assert!(
                    ratio >= 3.0,
                    "hairline-strong{suffix} on {plane}{suffix}: {ratio:.2}"
                );
            }
            for (fill, ink) in [("active", "on-active"), ("terracotta", "on-terracotta")] {
                let ratio = contrast(get(ink), get(fill));
                assert!(ratio >= 4.5, "{ink}{suffix} on {fill}{suffix}: {ratio:.2}");
            }
        }
    }

    #[test]
    fn every_theme_lifts_the_raised_composer_card_off_its_own_sheet() {
        let lightness = |value: Color| match value {
            Color::Rgb { r, g, b } => u32::from(r) + u32::from(g) + u32::from(b),
            _ => 0,
        };
        let raised = chrome::RAISED;
        let sheet = chrome::SHEET;
        for (name, table) in THEMES.iter().chain(LIGHT_THEMES.iter()) {
            let pairs = palette_pairs(table);
            let find = |value: Color| {
                pairs
                    .iter()
                    .find(|(from, _)| *from == value)
                    .map_or(value, |(_, to)| *to)
            };
            if !matches!(*name, DEFAULT | "high-contrast" | "monochrome") {
                assert_eq!(
                    find(crate::chrome::ACTIVE),
                    find(crate::chrome::INFO),
                    "{name} inherits its own focus edge"
                );
                assert_eq!(
                    find(crate::dialog::FOCUSED_TEXT),
                    find(crate::chrome::CHROME),
                    "{name} keeps its text selection ink"
                );
            }
            let (card, plane) = (find(raised), find(sheet));
            if plane == sheet {
                continue;
            }
            assert_ne!(card, raised, "{name} maps the raised card");
            assert!(
                lightness(card) >= lightness(plane),
                "{name}: the raised card sits above the sheet"
            );
        }
    }

    #[test]
    fn unset_and_system_theme_modes_follow_light_terminal_reports() {
        for (name, dark, light) in [
            ("ycoding", 0x0d0e13, 0xf3f3f9),
            ("one-dark", 0x282c34, 0xfafafa),
            ("one-dark-pro", 0x282c34, 0xfafafa),
        ] {
            for (mode, expected) in [
                (None, light),
                (Some("dark"), dark),
                (Some("light"), light),
                (Some("system"), light),
            ] {
                let mut app = crate::session::App::new(
                    ycoding_client::Location {
                        directory: "/repo".into(),
                        workspace_id: None,
                    },
                    crate::launch::Selection::Home,
                );
                let mut settings = serde_json::json!({"theme": {"name": name}});
                if let Some(mode) = mode {
                    settings["theme"]["mode"] = mode.into();
                }
                app.apply_settings(crate::settings::Settings::with(settings));
                app.system_light = false;
                for key in terminal::decode_input(b"\x1b[?997;2n") {
                    app.press(key, (100, 30));
                }
                let frame = crate::view::frame(&app, (100, 30));
                let line = frame
                    .lines
                    .iter()
                    .find(|line| line.ink == Ink::Normal)
                    .unwrap();
                assert_eq!(
                    terminal::cells(line, frame.width)[0].0.background_color,
                    Some(color(expected)),
                    "{name} {mode:?}"
                );
            }
        }
    }

    #[test]
    fn dark_themes_follow_terminal_background_and_explicit_mode() {
        for (name, dark_background, dark_text, light_background, light_text) in [
            ("ycoding", 0x0d0e13, 0xf2f2fa, 0xf3f3f9, 0x191927),
            ("one-dark", 0x282c34, 0xabb2bf, 0xfafafa, 0x383a42),
            ("one-dark-pro", 0x282c34, 0xabb2bf, 0xfafafa, 0x383a42),
        ] {
            for (mode, background, expected_background, expected_text) in [
                ("system", "15;12", dark_background, dark_text),
                ("system", "15;13", dark_background, dark_text),
                ("system", "0;15", light_background, light_text),
                ("dark", "0;15", dark_background, dark_text),
                ("light", "15;12", light_background, light_text),
            ] {
                let mut app = crate::session::App::new(
                    ycoding_client::Location {
                        directory: "/repo".into(),
                        workspace_id: None,
                    },
                    crate::launch::Selection::Home,
                );
                app.apply_settings(crate::settings::Settings::with(serde_json::json!({
                    "theme": {"name": name, "mode": mode}
                })));
                app.system_light = system_light(Some(background));
                let frame = crate::view::frame(&app, (100, 30));
                let line = frame
                    .lines
                    .iter()
                    .find(|line| line.ink == Ink::Normal)
                    .unwrap();
                let style = terminal::cells(line, frame.width)[0].0;
                assert_eq!(
                    style.background_color,
                    Some(color(expected_background)),
                    "{name} {mode} {background}"
                );
                assert_eq!(
                    style.foreground_color,
                    Some(color(expected_text)),
                    "{name} {mode} {background}"
                );
            }
        }
    }

    #[test]
    fn terminal_background_palette_uses_luminance() {
        for (value, expected) in [
            ("15;9", false),
            ("15;10", true),
            ("15;12", false),
            ("15;13", false),
            ("0;7", true),
            ("0;231", true),
            ("15;16", false),
            ("0;243", false),
            ("0;244", true),
            ("bad", false),
        ] {
            assert_eq!(system_light(Some(value)), expected, "{value}");
        }
    }

    #[test]
    fn github_keyword_and_markdown_code_keep_distinct_mode_colours() {
        for (mode, keyword, code) in [("dark", 0xff7b72, 0xff7b72), ("light", 0xcf222e, 0xbf3989)] {
            let mut app = crate::session::App::new(
                ycoding_client::Location {
                    directory: "/repo".into(),
                    workspace_id: None,
                },
                crate::launch::Selection::Exact("ses_test".into()),
            );
            app.apply_settings(crate::settings::Settings::with(serde_json::json!({
                "theme": {"name": "github", "mode": mode}
            })));
            app.transcript.messages = vec![serde_json::json!({
                "id": "msg_test", "type": "assistant",
                "content": [{"type":"text", "text":"`inline_marker`\n\n```js\nconst x = 1\n```"}]
            })];
            let frame = crate::view::frame(&app, (100, 30));
            for (text, expected) in [("inline_marker", code), ("const", keyword)] {
                let line = frame
                    .lines
                    .iter()
                    .find(|line| line.text.contains(text))
                    .unwrap();
                let index = line.text.find(text).unwrap();
                let cells = terminal::cells(line, frame.width);
                assert_eq!(
                    cells[index].0.foreground_color,
                    Some(color(expected)),
                    "{mode} {text}"
                );
            }
        }
    }

    #[test]
    fn catppuccin_light_and_system_light_render_named_palette() {
        for mode in ["light", "system"] {
            let mut app = crate::session::App::new(
                ycoding_client::Location {
                    directory: "/repo".into(),
                    workspace_id: None,
                },
                crate::launch::Selection::Home,
            );
            app.apply_settings(crate::settings::Settings::with(serde_json::json!({
                "theme": {"name": "catppuccin", "mode": mode}
            })));
            app.system_light = true;
            let frame = crate::view::frame(&app, (100, 30));
            let line = frame
                .lines
                .iter()
                .find(|line| line.ink == Ink::Normal)
                .unwrap();
            let (style, _) = &terminal::cells(line, frame.width)[0];
            assert_eq!(style.foreground_color, Some(color(0x4c4f69)), "{mode}");
            assert_eq!(style.background_color, Some(color(0xeff1f5)), "{mode}");
        }
    }

    #[test]
    fn syntax_colours_survive_the_theme_swap() {
        for name in names() {
            assert!(SYNTAX.iter().any(|(item, _)| *item == name), "{name}");
            for (index, value) in syntax(name, false).into_iter().enumerate() {
                let mut line = Line::new("x", Ink::Normal);
                line.spans = vec![(
                    semantic_style(crate::dialog::style(
                        semantic(index as u8),
                        chrome::BACKGROUND,
                        false,
                    )),
                    "x".into(),
                )];
                let mut frame = Frame {
                    width: 1,
                    lines: vec![line],
                    cursor: None,
                };
                apply(&mut frame, name);
                assert_eq!(
                    frame.lines[0].spans[0].0.foreground_color,
                    Some(value),
                    "{name}"
                );
            }
        }
    }
}

#[cfg(test)]
mod accent_tests {
    use super::*;

    #[test]
    fn a_chosen_accent_recolours_highlights_and_the_theme_choice_keeps_them() {
        let drawn = |chosen: &str| {
            let success = crate::chrome::SUCCESS;
            let mut frame = Frame {
                width: 1,
                lines: vec![crate::chrome::line(
                    vec![(crate::dialog::style(success, success, false), "x".into())],
                    1,
                    success,
                )],
                cursor: None,
            };
            apply(&mut frame, DEFAULT);
            accent(&mut frame, chosen, DEFAULT, false);
            frame.lines[0].spans[0].0.foreground_color
        };
        assert_eq!(drawn("theme"), Some(crate::chrome::SUCCESS));
        assert_eq!(drawn("violet"), Some(color(0xbea6ff)));
    }
}
