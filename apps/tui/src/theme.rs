use crate::style::{Color, ContentStyle};
use crate::terminal::{self, Frame};

pub(crate) const DEFAULT: &str = "ycoding";

pub(crate) fn names() -> impl Iterator<Item = &'static str> {
    THEMES.iter().map(|(name, _)| *name)
}

pub(crate) fn known(name: &str) -> bool {
    names().any(|item| item == name)
}

fn color(value: u32) -> Color {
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

fn palette_pairs(table: &[(u32, u32)]) -> Vec<(Color, Color)> {
    let dim = |value: Color| {
        crate::dialog::dim_by(
            ContentStyle {
                foreground_color: Some(value),
                ..ContentStyle::default()
            },
            150,
        )
        .foreground_color
        .unwrap_or(value)
    };
    let shadow = table
        .iter()
        .all(|(from, _)| *from != 0x080c14)
        .then(|| {
            let desk = table.iter().find(|(from, _)| *from == 0x10131b)?.1;
            let shade = |shift: u32| ((desk >> shift & 0xff) * 86 / 100) << shift;
            Some((0x080c14, shade(16) | shade(8) | shade(0)))
        })
        .flatten();
    let raised = table
        .iter()
        .all(|(from, _)| *from != 0x272a32)
        .then(|| {
            let sheet = table
                .iter()
                .find(|(from, to)| *from == 0x1d2027 && *to != 0x1d2027)?
                .1;
            let lift = |shift: u32| {
                let channel = sheet >> shift & 0xff;
                (channel + (0xff - channel) * 6 / 100) << shift
            };
            Some((0x272a32, lift(16) | lift(8) | lift(0)))
        })
        .flatten();
    let inherited = [
        (0x4d8eff, 0xadc6ff),
        (0x002e6a, 0x181b23),
        (0x17243b, 0x1d2027),
    ]
    .into_iter()
    .filter_map(|(role, parent)| {
        if table.iter().any(|(from, _)| *from == role) {
            return None;
        }
        table
            .iter()
            .find(|(from, _)| *from == parent)
            .map(|(_, to)| (role, *to))
    });
    table
        .iter()
        .copied()
        .chain(inherited)
        .chain(shadow)
        .chain(raised)
        .map(|(from, to)| (color(from), color(to)))
        .chain(
            table
                .iter()
                .map(|(from, to)| (dim(color(*from)), dim(color(*to)))),
        )
        .collect()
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
    let to = color(if light { *light_value } else { *dark_value });
    let success = crate::chrome::SUCCESS;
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
        .map_or(value, |(_, to)| *to)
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

const DAYLIGHT: &[(u32, u32)] = &[
    (0x4d8eff, 0x2563eb),
    (0x002e6a, 0xffffff),
    (0xe0e2ed, 0x1b1c19),
    (0x10131b, 0xfbf9f4),
    (0x080c14, 0xdbdad5),
    (0xc2c6d6, 0x434655),
    (0x181b23, 0xf5f3ee),
    (0x1d2027, 0xffffff),
    (0x17243b, 0xe4ecff),
    (0x272a32, 0xf0eee9),
    (0x0b0e15, 0xeae8e3),
    (0x424754, 0xc3c6d7),
    (0x8f9bb4, 0x645e55),
    (0x8c909f, 0x5b6070),
    (0x747a8d, 0x737686),
    (0x62dcad, 0x00513a),
    (0xffb4a1, 0x943700),
    (0xf6c36b, 0x92400e),
    (0xadc6ff, 0x004ac6),
    (0x9d7cd8, 0xd68c27),
    (0xf5a742, 0xd68c27),
    (0x7fd88f, 0x3d9a57),
    (0xfab283, 0x3b7dd8),
    (0x56b6c2, 0x318795),
    (0xeeeeee, 0x1a1a1a),
    (0x808080, 0x8a8a8a),
    (0x173327, 0xe4f2ea),
    (0x3d201a, 0xffdbcd),
    (0x5d1805, 0xffffff),
    (0xe5c07b, 0xb0851f),
    (0xb35e64, 0xc53b53),
    (0xb48f4a, 0xd68c27),
    (0x4fa884, 0x1e725c),
    (0x5d8ec2, 0x318795),
    (0x828bb8, 0x7086b5),
    (0xb8db87, 0x4db380),
    (0xe26a75, 0xf52a65),
    (0xe06c75, 0xd1383d),
];

#[cfg(test)]
pub(crate) fn daylight(value: Color) -> Color {
    DAYLIGHT
        .iter()
        .find(|(from, _)| color(*from) == value)
        .map_or(value, |(_, to)| color(*to))
}

fn apply_pairs(frame: &mut Frame, pairs: &[(Color, Color)], syntax: [Color; 19]) {
    let swap = |value: Option<Color>| {
        value.map(|value| {
            pairs
                .iter()
                .find(|(from, _)| *from == value)
                .map_or(value, |(_, to)| *to)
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
        for (mut style, text) in terminal::cells(line, width) {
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
                Some((last, value)) if *last == style => value.push_str(&text),
                _ => spans.push((style, text)),
            }
        }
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

const LIGHT_THEMES: &[(&str, &[(u32, u32)])] = &[
    (
        "carbonfox",
        &[
            (0xe0e2ed, 0x161616),
            (0x10131b, 0xffffff),
            (0xc2c6d6, 0x6f6f6f),
            (0x181b23, 0xffffff),
            (0x1d2027, 0xf4f4f4),
            (0x0b0e15, 0xf4f4f4),
            (0x424754, 0xdcdcdc),
            (0x8f9bb4, 0x6f6f6f),
            (0x8c909f, 0x6f6f6f),
            (0x747a8d, 0x6f6f6f),
            (0x62dcad, 0x198038),
            (0xffb4a1, 0x9f1853),
            (0xf6c36b, 0x007d79),
            (0xadc6ff, 0x0043ce),
            (0x9d7cd8, 0x0043ce),
            (0xf5a742, 0x000000),
            (0x7fd88f, 0x198038),
            (0xfab283, 0x0043ce),
            (0x56b6c2, 0x0072c3),
            (0xeeeeee, 0x161616),
            (0x808080, 0xdcdcdc),
            (0x173327, 0xdefbe6),
            (0x3d201a, 0xfff1f1),
            (0x5d1805, 0xffffff),
            (0xe5c07b, 0x6929c4),
            (0xb35e64, 0x9f1853),
            (0xb48f4a, 0x007d79),
            (0x4fa884, 0x198038),
            (0x5d8ec2, 0x0043ce),
            (0x828bb8, 0x0043ce),
            (0xb8db87, 0x198038),
            (0xe26a75, 0x9f1853),
            (0xe06c75, 0x161616),
        ],
    ),
    (
        "catppuccin",
        &[
            (0xe0e2ed, 0x4c4f69),
            (0x10131b, 0xeff1f5),
            (0xc2c6d6, 0x7c7f93),
            (0x181b23, 0xeff1f5),
            (0x1d2027, 0xe6e9ef),
            (0x0b0e15, 0xdce0e8),
            (0x424754, 0xccd0da),
            (0x8f9bb4, 0x7c7f93),
            (0x8c909f, 0x7c7f93),
            (0x747a8d, 0x7c7f93),
            (0x62dcad, 0x40a02b),
            (0xffb4a1, 0xd20f39),
            (0xf6c36b, 0xdf8e1d),
            (0xadc6ff, 0x179299),
            (0x9d7cd8, 0x8839ef),
            (0xf5a742, 0xfe640b),
            (0x7fd88f, 0x40a02b),
            (0xfab283, 0x1e66f5),
            (0x56b6c2, 0x04a5e5),
            (0xeeeeee, 0x4c4f69),
            (0x808080, 0x6c6f85),
            (0x173327, 0xc9e3cb),
            (0x3d201a, 0xe9d3d6),
            (0x5d1805, 0xeff1f5),
            (0xe5c07b, 0xdf8e1d),
            (0xb35e64, 0xd20f39),
            (0xb48f4a, 0xdf8e1d),
            (0x4fa884, 0x40a02b),
            (0x5d8ec2, 0x179299),
            (0x828bb8, 0xfe640b),
            (0xb8db87, 0x40a02b),
            (0xe26a75, 0xd20f39),
            (0xe06c75, 0xd20f39),
        ],
    ),
    (
        "cobalt2",
        &[
            (0xe0e2ed, 0x193549),
            (0x10131b, 0xffffff),
            (0xc2c6d6, 0x5c6b7d),
            (0x181b23, 0xffffff),
            (0x1d2027, 0xf5f7fa),
            (0x0b0e15, 0xe8ecf1),
            (0x424754, 0xd3dae3),
            (0x8f9bb4, 0x5c6b7d),
            (0x8c909f, 0x5c6b7d),
            (0x747a8d, 0x5c6b7d),
            (0x62dcad, 0x4caf50),
            (0xffb4a1, 0xe91e63),
            (0xf6c36b, 0xff9800),
            (0xadc6ff, 0xff5722),
            (0x9d7cd8, 0xff9800),
            (0xf5a742, 0xe91e63),
            (0x7fd88f, 0x4caf50),
            (0xfab283, 0x0066cc),
            (0x56b6c2, 0x00acc1),
            (0xeeeeee, 0x193549),
            (0x808080, 0xd3dae3),
            (0x173327, 0xe8f5e9),
            (0x3d201a, 0xffebee),
            (0x5d1805, 0xffffff),
            (0xe5c07b, 0xff5722),
            (0xb35e64, 0xe91e63),
            (0xb48f4a, 0xff9800),
            (0x4fa884, 0x4caf50),
            (0x5d8ec2, 0xff5722),
            (0x828bb8, 0x00acc1),
            (0xb8db87, 0x4caf50),
            (0xe26a75, 0xe91e63),
            (0xe06c75, 0x193549),
        ],
    ),
    (
        "cursor",
        &[
            (0xe0e2ed, 0x141414),
            (0x10131b, 0xfcfcfc),
            (0xc2c6d6, 0x141414),
            (0x181b23, 0xfcfcfc),
            (0x1d2027, 0xf3f3f3),
            (0x0b0e15, 0xededed),
            (0x424754, 0x141414),
            (0x8f9bb4, 0x141414),
            (0x8c909f, 0x141414),
            (0x747a8d, 0x141414),
            (0x62dcad, 0x1f8a65),
            (0xffb4a1, 0xcf2d56),
            (0xf6c36b, 0xdb704b),
            (0xadc6ff, 0x3c7cab),
            (0x9d7cd8, 0x206595),
            (0xf5a742, 0x141414),
            (0x7fd88f, 0x1f8a65),
            (0xfab283, 0x206595),
            (0x56b6c2, 0x141414),
            (0xeeeeee, 0x141414),
            (0x808080, 0x141414),
            (0x173327, 0x1f8a65),
            (0x3d201a, 0xcf2d56),
            (0x5d1805, 0xfcfcfc),
            (0xe5c07b, 0x141414),
            (0xb35e64, 0xcf2d56),
            (0xb48f4a, 0xdb704b),
            (0x4fa884, 0x1f8a65),
            (0x5d8ec2, 0x3c7cab),
            (0x828bb8, 0x141414),
            (0xb8db87, 0x55a583),
            (0xe26a75, 0xe75e78),
            (0xe06c75, 0x141414),
        ],
    ),
    (
        "dracula",
        &[
            (0xe0e2ed, 0x282a36),
            (0x10131b, 0xf8f8f2),
            (0xc2c6d6, 0x6272a4),
            (0x181b23, 0xf8f8f2),
            (0x1d2027, 0xe8e8e2),
            (0x0b0e15, 0xd8d8d2),
            (0x424754, 0xc8c8c2),
            (0x8f9bb4, 0x6272a4),
            (0x8c909f, 0x6272a4),
            (0x747a8d, 0x6272a4),
            (0x62dcad, 0x50fa7b),
            (0xffb4a1, 0xff5555),
            (0xf6c36b, 0xf1fa8c),
            (0xadc6ff, 0xffb86c),
            (0x9d7cd8, 0xbd93f9),
            (0xf5a742, 0xffb86c),
            (0x7fd88f, 0x50fa7b),
            (0xfab283, 0x8be9fd),
            (0x56b6c2, 0xff79c6),
            (0xeeeeee, 0x282a36),
            (0x808080, 0x6272a4),
            (0x173327, 0xe0ffe0),
            (0x3d201a, 0xffe0e0),
            (0x5d1805, 0xf8f8f2),
            (0xe5c07b, 0xf1fa8c),
            (0xb35e64, 0xff5555),
            (0xb48f4a, 0xf1fa8c),
            (0x4fa884, 0x50fa7b),
            (0x5d8ec2, 0xffb86c),
            (0x828bb8, 0x6272a4),
            (0xb8db87, 0x50fa7b),
            (0xe26a75, 0xff5555),
            (0xe06c75, 0x282a36),
        ],
    ),
    (
        "everforest",
        &[
            (0xe0e2ed, 0x5c6a72),
            (0x10131b, 0xfdf6e3),
            (0xc2c6d6, 0xa6b0a0),
            (0x181b23, 0xfdf6e3),
            (0x1d2027, 0xefebd4),
            (0x0b0e15, 0xf4f0d9),
            (0x424754, 0x939f91),
            (0x8f9bb4, 0xa6b0a0),
            (0x8c909f, 0xa6b0a0),
            (0x747a8d, 0xa6b0a0),
            (0x62dcad, 0x8da101),
            (0xffb4a1, 0xf85552),
            (0xf6c36b, 0xf57d26),
            (0xadc6ff, 0x35a77c),
            (0x9d7cd8, 0xdf69ba),
            (0xf5a742, 0xf57d26),
            (0x7fd88f, 0x8da101),
            (0xfab283, 0x8da101),
            (0x56b6c2, 0x35a77c),
            (0xeeeeee, 0x5c6a72),
            (0x808080, 0xa6b0a0),
            (0x173327, 0xc5d5c5),
            (0x3d201a, 0xe7c8cb),
            (0x5d1805, 0xfdf6e3),
            (0xe5c07b, 0xdfa000),
            (0xb35e64, 0xf85552),
            (0xb48f4a, 0xf57d26),
            (0x4fa884, 0x8da101),
            (0x5d8ec2, 0x35a77c),
            (0x828bb8, 0x7086b5),
            (0xb8db87, 0x4db380),
            (0xe26a75, 0xf52a65),
            (0xe06c75, 0xf85552),
        ],
    ),
    (
        "flexoki",
        &[
            (0xe0e2ed, 0x100f0f),
            (0x10131b, 0xfffcf0),
            (0xc2c6d6, 0x6f6e69),
            (0x181b23, 0xfffcf0),
            (0x1d2027, 0xf2f0e5),
            (0x0b0e15, 0xe6e4d9),
            (0x424754, 0xb7b5ac),
            (0x8f9bb4, 0x6f6e69),
            (0x8c909f, 0x6f6e69),
            (0x747a8d, 0x6f6e69),
            (0x62dcad, 0x66800b),
            (0xffb4a1, 0xaf3029),
            (0xf6c36b, 0xbc5215),
            (0xadc6ff, 0x24837b),
            (0x9d7cd8, 0x5e409d),
            (0xf5a742, 0xbc5215),
            (0x7fd88f, 0x24837b),
            (0xfab283, 0x205ea6),
            (0x56b6c2, 0x24837b),
            (0xeeeeee, 0x100f0f),
            (0x808080, 0x6f6e69),
            (0x173327, 0xc5d5c5),
            (0x3d201a, 0xe7c8cb),
            (0x5d1805, 0xfffcf0),
            (0xe5c07b, 0xad8301),
            (0xb35e64, 0xaf3029),
            (0xb48f4a, 0xbc5215),
            (0x4fa884, 0x66800b),
            (0x5d8ec2, 0x24837b),
            (0x828bb8, 0x205ea6),
            (0xb8db87, 0x66800b),
            (0xe26a75, 0xaf3029),
            (0xe06c75, 0x205ea6),
        ],
    ),
    (
        "github",
        &[
            (0xe0e2ed, 0x24292f),
            (0x10131b, 0xffffff),
            (0xc2c6d6, 0x57606a),
            (0x181b23, 0xffffff),
            (0x1d2027, 0xf6f8fa),
            (0x0b0e15, 0xf0f3f6),
            (0x424754, 0xd0d7de),
            (0x8f9bb4, 0x57606a),
            (0x8c909f, 0x57606a),
            (0x747a8d, 0x57606a),
            (0x62dcad, 0x1a7f37),
            (0xffb4a1, 0xcf222e),
            (0xf6c36b, 0x9a6700),
            (0xadc6ff, 0xbc4c00),
            (0x9d7cd8, 0x0969da),
            (0xf5a742, 0xbc4c00),
            (0x7fd88f, 0xbf3989),
            (0xfab283, 0x0969da),
            (0x56b6c2, 0x1b7c83),
            (0xeeeeee, 0x24292f),
            (0x808080, 0xd0d7de),
            (0x173327, 0xdafbe1),
            (0x3d201a, 0xffebe9),
            (0x5d1805, 0xffffff),
            (0xe5c07b, 0x9a6700),
            (0xb35e64, 0xcf222e),
            (0xb48f4a, 0x9a6700),
            (0x4fa884, 0x1a7f37),
            (0x5d8ec2, 0xbc4c00),
            (0x828bb8, 0x0969da),
            (0xb8db87, 0x1a7f37),
            (0xe26a75, 0xcf222e),
            (0xe06c75, 0xbc4c00),
        ],
    ),
    (
        "gruvbox",
        &[
            (0xe0e2ed, 0x3c3836),
            (0x10131b, 0xfbf1c7),
            (0xc2c6d6, 0x7c6f64),
            (0x181b23, 0xfbf1c7),
            (0x1d2027, 0xebdbb2),
            (0x0b0e15, 0xd5c4a1),
            (0x424754, 0xbdae93),
            (0x8f9bb4, 0x7c6f64),
            (0x8c909f, 0x7c6f64),
            (0x747a8d, 0x7c6f64),
            (0x62dcad, 0x79740e),
            (0xffb4a1, 0x9d0006),
            (0xf6c36b, 0xaf3a03),
            (0xadc6ff, 0xb57614),
            (0x9d7cd8, 0x076678),
            (0xf5a742, 0xaf3a03),
            (0x7fd88f, 0xb57614),
            (0xfab283, 0x427b58),
            (0x56b6c2, 0x79740e),
            (0xeeeeee, 0x3c3836),
            (0x808080, 0x7c6f64),
            (0x173327, 0xcec99e),
            (0x3d201a, 0xd3bdb9),
            (0x5d1805, 0xfbf1c7),
            (0xe5c07b, 0x8f3f71),
            (0xb35e64, 0x9d0006),
            (0xb48f4a, 0xaf3a03),
            (0x4fa884, 0x79740e),
            (0x5d8ec2, 0xb57614),
            (0x828bb8, 0x427b58),
            (0xb8db87, 0x79740e),
            (0xe26a75, 0x9d0006),
            (0xe06c75, 0x076678),
        ],
    ),
    (
        "high-contrast",
        &[
            (0xe0e2ed, 0x000000),
            (0x10131b, 0xffffff),
            (0xc2c6d6, 0x404040),
            (0x181b23, 0xffffff),
            (0x1d2027, 0xf0f0f0),
            (0x0b0e15, 0xe0e0e0),
            (0x424754, 0x595959),
            (0x8f9bb4, 0x404040),
            (0x8c909f, 0x404040),
            (0x747a8d, 0x595959),
            (0x62dcad, 0x004c06),
            (0xffb4a1, 0x8a0000),
            (0xf6c36b, 0x4c4000),
            (0xadc6ff, 0x003f87),
            (0x9d7cd8, 0x6d0091),
            (0xf5a742, 0x6b3200),
            (0x7fd88f, 0x004c06),
            (0xfab283, 0x003f87),
            (0x56b6c2, 0x00484f),
            (0xeeeeee, 0x000000),
            (0x808080, 0x404040),
            (0x173327, 0xe0eae1),
            (0x3d201a, 0xf1e0e0),
            (0x5d1805, 0xffffff),
            (0xe5c07b, 0x4c4000),
            (0xb35e64, 0x8a0000),
            (0xb48f4a, 0x4c4000),
            (0x4fa884, 0x004c06),
            (0x5d8ec2, 0x003f87),
            (0x828bb8, 0x00484f),
            (0xb8db87, 0x004c06),
            (0xe26a75, 0x8a0000),
            (0xe06c75, 0x8a0000),
        ],
    ),
    (
        "kanagawa",
        &[
            (0xe0e2ed, 0x54433a),
            (0x10131b, 0xf2e9de),
            (0xc2c6d6, 0x9e9389),
            (0x181b23, 0xf2e9de),
            (0x1d2027, 0xeae4d7),
            (0x0b0e15, 0xe3dcd2),
            (0x424754, 0xd4cbbf),
            (0x8f9bb4, 0x9e9389),
            (0x8c909f, 0x9e9389),
            (0x747a8d, 0x9e9389),
            (0x62dcad, 0x98bb6c),
            (0xffb4a1, 0xe82424),
            (0xf6c36b, 0xd7a657),
            (0xadc6ff, 0x76946a),
            (0x9d7cd8, 0x957fb8),
            (0xf5a742, 0xd7a657),
            (0x7fd88f, 0x98bb6c),
            (0xfab283, 0x2d4f67),
            (0x56b6c2, 0x76946a),
            (0xeeeeee, 0x54433a),
            (0x808080, 0x9e9389),
            (0x173327, 0xdde8d6),
            (0x3d201a, 0xf2dada),
            (0x5d1805, 0xf2e9de),
            (0xe5c07b, 0xc38d9d),
            (0xb35e64, 0xe82424),
            (0xb48f4a, 0xd7a657),
            (0x4fa884, 0x98bb6c),
            (0x5d8ec2, 0x76946a),
            (0x828bb8, 0x2d4f67),
            (0xb8db87, 0x89af5b),
            (0xe26a75, 0xd61f1f),
            (0xe06c75, 0x54433a),
        ],
    ),
    (
        "lucent-orng",
        &[
            (0xe0e2ed, 0x1a1a1a),
            (0x10131b, 0x000000),
            (0xc2c6d6, 0x8a8a8a),
            (0x181b23, 0x000000),
            (0x1d2027, 0x000000),
            (0x0b0e15, 0x000000),
            (0x424754, 0xec5b2b),
            (0x8f9bb4, 0x8a8a8a),
            (0x8c909f, 0x8a8a8a),
            (0x747a8d, 0x8a8a8a),
            (0x62dcad, 0x0062d1),
            (0xffb4a1, 0xd1383d),
            (0xf6c36b, 0xec5b2b),
            (0xadc6ff, 0x318795),
            (0x9d7cd8, 0xec5b2b),
            (0xf5a742, 0xec5b2b),
            (0x7fd88f, 0x0062d1),
            (0xfab283, 0xec5b2b),
            (0x56b6c2, 0x318795),
            (0xeeeeee, 0x1a1a1a),
            (0x808080, 0x8a8a8a),
            (0x173327, 0x000000),
            (0x3d201a, 0x000000),
            (0x5d1805, 0xffffff),
            (0xe5c07b, 0xb0851f),
            (0xb35e64, 0xd1383d),
            (0xb48f4a, 0xec5b2b),
            (0x4fa884, 0x0062d1),
            (0x5d8ec2, 0x318795),
            (0x828bb8, 0x7086b5),
            (0xb8db87, 0x0062d1),
            (0xe26a75, 0xf52a65),
            (0xe06c75, 0xd1383d),
        ],
    ),
    (
        "material",
        &[
            (0xe0e2ed, 0x263238),
            (0x10131b, 0xfafafa),
            (0xc2c6d6, 0x90a4ae),
            (0x181b23, 0xfafafa),
            (0x1d2027, 0xf5f5f5),
            (0x0b0e15, 0xe7e7e8),
            (0x424754, 0xe0e0e0),
            (0x8f9bb4, 0x90a4ae),
            (0x8c909f, 0x90a4ae),
            (0x747a8d, 0x90a4ae),
            (0x62dcad, 0x91b859),
            (0xffb4a1, 0xe53935),
            (0xf6c36b, 0xffb300),
            (0xadc6ff, 0xf4511e),
            (0x9d7cd8, 0x6182b8),
            (0xf5a742, 0xf4511e),
            (0x7fd88f, 0x91b859),
            (0xfab283, 0x39adb5),
            (0x56b6c2, 0x7c4dff),
            (0xeeeeee, 0x263238),
            (0x808080, 0xe0e0e0),
            (0x173327, 0xe8f5e9),
            (0x3d201a, 0xffebee),
            (0x5d1805, 0xfafafa),
            (0xe5c07b, 0xffb300),
            (0xb35e64, 0xe53935),
            (0xb48f4a, 0xffb300),
            (0x4fa884, 0x91b859),
            (0x5d8ec2, 0xf4511e),
            (0x828bb8, 0x39adb5),
            (0xb8db87, 0x91b859),
            (0xe26a75, 0xe53935),
            (0xe06c75, 0x263238),
        ],
    ),
    (
        "matrix",
        &[
            (0xe0e2ed, 0x203022),
            (0x10131b, 0xeef3ea),
            (0xc2c6d6, 0x748476),
            (0x181b23, 0xeef3ea),
            (0x1d2027, 0xe4ebe1),
            (0x0b0e15, 0xdae1d7),
            (0x424754, 0x748476),
            (0x8f9bb4, 0x748476),
            (0x8c909f, 0x748476),
            (0x747a8d, 0x748476),
            (0x62dcad, 0x1cc24b),
            (0xffb4a1, 0xff4b4b),
            (0xf6c36b, 0xe6ff57),
            (0xadc6ff, 0x30b3ff),
            (0x9d7cd8, 0x24f6d9),
            (0xf5a742, 0xe6ff57),
            (0x7fd88f, 0x1cc24b),
            (0xfab283, 0x30b3ff),
            (0x56b6c2, 0x24f6d9),
            (0xeeeeee, 0x203022),
            (0x808080, 0x748476),
            (0x173327, 0xd6e7d2),
            (0x3d201a, 0xf2d2d2),
            (0x5d1805, 0xeef3ea),
            (0xe5c07b, 0xffa83d),
            (0xb35e64, 0xff4b4b),
            (0xb48f4a, 0xe6ff57),
            (0x4fa884, 0x1cc24b),
            (0x5d8ec2, 0x30b3ff),
            (0x828bb8, 0x30b3ff),
            (0xb8db87, 0x5dac7e),
            (0xe26a75, 0xd53a3a),
            (0xe06c75, 0x203022),
        ],
    ),
    (
        "mercury",
        &[
            (0xe0e2ed, 0x363644),
            (0x10131b, 0xffffff),
            (0xc2c6d6, 0x70707d),
            (0x181b23, 0xffffff),
            (0x1d2027, 0xfbfcfd),
            (0x0b0e15, 0xf4f5f9),
            (0x424754, 0x707393),
            (0x8f9bb4, 0x70707d),
            (0x8c909f, 0x70707d),
            (0x747a8d, 0x70707d),
            (0x62dcad, 0x036e43),
            (0xffb4a1, 0xb0175f),
            (0xf6c36b, 0xa44200),
            (0xadc6ff, 0x007f95),
            (0x9d7cd8, 0x1e1e2a),
            (0xf5a742, 0x1e1e2a),
            (0x7fd88f, 0x036e43),
            (0xfab283, 0x465bd1),
            (0x56b6c2, 0x5266eb),
            (0xeeeeee, 0x363644),
            (0x808080, 0x707393),
            (0x173327, 0x188554),
            (0x3d201a, 0xd03275),
            (0x5d1805, 0xffffff),
            (0xe5c07b, 0xa44200),
            (0xb35e64, 0xb0175f),
            (0xb48f4a, 0xa44200),
            (0x4fa884, 0x036e43),
            (0x5d8ec2, 0x007f95),
            (0x828bb8, 0x70707d),
            (0xb8db87, 0x036e43),
            (0xe26a75, 0xb0175f),
            (0xe06c75, 0x007f95),
        ],
    ),
    (
        "monokai",
        &[
            (0xe0e2ed, 0x272822),
            (0x10131b, 0xfafafa),
            (0xc2c6d6, 0x75715e),
            (0x181b23, 0xfafafa),
            (0x1d2027, 0xf0f0f0),
            (0x0b0e15, 0xe0e0e0),
            (0x424754, 0xd0d0d0),
            (0x8f9bb4, 0x75715e),
            (0x8c909f, 0x75715e),
            (0x747a8d, 0x75715e),
            (0x62dcad, 0xa6e22e),
            (0xffb4a1, 0xf92672),
            (0xf6c36b, 0xfd971f),
            (0xadc6ff, 0xfd971f),
            (0x9d7cd8, 0xf92672),
            (0xf5a742, 0xfd971f),
            (0x7fd88f, 0xa6e22e),
            (0xfab283, 0x66d9ef),
            (0x56b6c2, 0xae81ff),
            (0xeeeeee, 0x272822),
            (0x808080, 0x75715e),
            (0x173327, 0xe0ffe0),
            (0x3d201a, 0xffe0e0),
            (0x5d1805, 0xfafafa),
            (0xe5c07b, 0xfd971f),
            (0xb35e64, 0xf92672),
            (0xb48f4a, 0xfd971f),
            (0x4fa884, 0xa6e22e),
            (0x5d8ec2, 0xfd971f),
            (0x828bb8, 0x75715e),
            (0xb8db87, 0xa6e22e),
            (0xe26a75, 0xf92672),
            (0xe06c75, 0x272822),
        ],
    ),
    (
        "nord",
        &[
            (0xe0e2ed, 0x2e3440),
            (0x10131b, 0xeceff4),
            (0xc2c6d6, 0x3b4252),
            (0x181b23, 0xeceff4),
            (0x1d2027, 0xe5e9f0),
            (0x0b0e15, 0xd8dee9),
            (0x424754, 0x4c566a),
            (0x8f9bb4, 0x3b4252),
            (0x8c909f, 0x3b4252),
            (0x747a8d, 0x3b4252),
            (0x62dcad, 0xa3be8c),
            (0xffb4a1, 0xbf616a),
            (0xf6c36b, 0xd08770),
            (0xadc6ff, 0x5e81ac),
            (0x9d7cd8, 0x5e81ac),
            (0xf5a742, 0xebcb8b),
            (0x7fd88f, 0xa3be8c),
            (0xfab283, 0x81a1c1),
            (0x56b6c2, 0x8fbcbb),
            (0xeeeeee, 0x2e3440),
            (0x808080, 0x4c566a),
            (0x173327, 0xe5e9f0),
            (0x3d201a, 0xe5e9f0),
            (0x5d1805, 0xeceff4),
            (0xe5c07b, 0xd08770),
            (0xb35e64, 0xbf616a),
            (0xb48f4a, 0xd08770),
            (0x4fa884, 0xa3be8c),
            (0x5d8ec2, 0x5e81ac),
            (0x828bb8, 0x4c566a),
            (0xb8db87, 0xa3be8c),
            (0xe26a75, 0xbf616a),
            (0xe06c75, 0x8fbcbb),
        ],
    ),
    (
        "one-dark",
        &[
            (0xe0e2ed, 0x383a42),
            (0x10131b, 0xfafafa),
            (0xc2c6d6, 0x696c77),
            (0x181b23, 0xfafafa),
            (0x1d2027, 0xf0f0f1),
            (0x0b0e15, 0xeaeaeb),
            (0x424754, 0xd1d1d2),
            (0x8f9bb4, 0xa0a1a7),
            (0x8c909f, 0x696c77),
            (0x747a8d, 0xc5c5c8),
            (0x62dcad, 0x50a14f),
            (0xffb4a1, 0xe45649),
            (0xf6c36b, 0xc18401),
            (0xadc6ff, 0x4078f2),
            (0x9d7cd8, 0xa626a4),
            (0xf5a742, 0x986801),
            (0x7fd88f, 0x50a14f),
            (0xfab283, 0x4078f2),
            (0x56b6c2, 0x0184bc),
            (0xeeeeee, 0x383a42),
            (0x808080, 0xa0a1a7),
            (0x173327, 0xe1f3df),
            (0x3d201a, 0xf5e2e1),
            (0x5d1805, 0xfafafa),
            (0xe5c07b, 0xc18401),
            (0xb35e64, 0xe45649),
            (0xb48f4a, 0xc18401),
            (0x4fa884, 0x50a14f),
            (0x5d8ec2, 0x4078f2),
            (0x828bb8, 0x0184bc),
            (0xb8db87, 0x489447),
            (0xe26a75, 0xd65145),
            (0xe06c75, 0xe45649),
        ],
    ),
    (
        "one-dark-pro",
        &[
            (0xe0e2ed, 0x383a42),
            (0x10131b, 0xfafafa),
            (0xc2c6d6, 0x696c77),
            (0x181b23, 0xfafafa),
            (0x1d2027, 0xf0f0f1),
            (0x0b0e15, 0xe5e5e6),
            (0x424754, 0xd1d1d2),
            (0x8f9bb4, 0x696c77),
            (0x8c909f, 0x696c77),
            (0x747a8d, 0xa0a1a7),
            (0x62dcad, 0x50a14f),
            (0xffb4a1, 0xca1243),
            (0xf6c36b, 0xc18401),
            (0xadc6ff, 0x4078f2),
            (0x9d7cd8, 0xca1243),
            (0xf5a742, 0xd75f00),
            (0x7fd88f, 0x50a14f),
            (0xfab283, 0xa626a4),
            (0x56b6c2, 0x4078f2),
            (0xeeeeee, 0x383a42),
            (0x808080, 0xa0a1a7),
            (0x173327, 0xe1f3df),
            (0x3d201a, 0xf5e2e7),
            (0x5d1805, 0xfafafa),
            (0xe5c07b, 0xa626a4),
            (0xb35e64, 0xca1243),
            (0xb48f4a, 0xc18401),
            (0x4fa884, 0x50a14f),
            (0x5d8ec2, 0x4078f2),
            (0x828bb8, 0x0184bc),
            (0xb8db87, 0x489447),
            (0xe26a75, 0xb00f3a),
            (0xe06c75, 0xca1243),
        ],
    ),
    (
        "orng",
        &[
            (0xe0e2ed, 0x1a1a1a),
            (0x10131b, 0xffffff),
            (0xc2c6d6, 0x8a8a8a),
            (0x181b23, 0xffffff),
            (0x1d2027, 0xfff7f1),
            (0x0b0e15, 0xf5f0eb),
            (0x424754, 0xec5b2b),
            (0x8f9bb4, 0x8a8a8a),
            (0x8c909f, 0x8a8a8a),
            (0x747a8d, 0x8a8a8a),
            (0x62dcad, 0x0062d1),
            (0xffb4a1, 0xd1383d),
            (0xf6c36b, 0xec5b2b),
            (0xadc6ff, 0x318795),
            (0x9d7cd8, 0xec5b2b),
            (0xf5a742, 0xec5b2b),
            (0x7fd88f, 0x0062d1),
            (0xfab283, 0xec5b2b),
            (0x56b6c2, 0x318795),
            (0xeeeeee, 0x1a1a1a),
            (0x808080, 0x8a8a8a),
            (0x173327, 0xd0e5f5),
            (0x3d201a, 0xe7c8cb),
            (0x5d1805, 0xffffff),
            (0xe5c07b, 0xb0851f),
            (0xb35e64, 0xd1383d),
            (0xb48f4a, 0xec5b2b),
            (0x4fa884, 0x0062d1),
            (0x5d8ec2, 0x318795),
            (0x828bb8, 0x7086b5),
            (0xb8db87, 0x0062d1),
            (0xe26a75, 0xf52a65),
            (0xe06c75, 0xd1383d),
        ],
    ),
    (
        "osaka-jade",
        &[
            (0xe0e2ed, 0x111c18),
            (0x10131b, 0xf6f5dd),
            (0xc2c6d6, 0x53685b),
            (0x181b23, 0xf6f5dd),
            (0x1d2027, 0xe8e7cc),
            (0x0b0e15, 0xd5d4b8),
            (0x424754, 0xa8a78c),
            (0x8f9bb4, 0x53685b),
            (0x8c909f, 0x53685b),
            (0x747a8d, 0x53685b),
            (0x62dcad, 0x3d7a52),
            (0xffb4a1, 0xc7392d),
            (0xf6c36b, 0xb5a020),
            (0xadc6ff, 0x1faa90),
            (0x9d7cd8, 0x1faa90),
            (0xf5a742, 0x111c18),
            (0x7fd88f, 0x3d7a52),
            (0xfab283, 0x1faa90),
            (0x56b6c2, 0x3d7a52),
            (0xeeeeee, 0x111c18),
            (0x808080, 0x53685b),
            (0x173327, 0xd5e5da),
            (0x3d201a, 0xe5d5d5),
            (0x5d1805, 0xf6f5dd),
            (0xe5c07b, 0xa8527a),
            (0xb35e64, 0xc7392d),
            (0xb48f4a, 0xb5a020),
            (0x4fa884, 0x3d7a52),
            (0x5d8ec2, 0x1faa90),
            (0x828bb8, 0x1faa90),
            (0xb8db87, 0x3d7a52),
            (0xe26a75, 0xc7392d),
            (0xe06c75, 0x111c18),
        ],
    ),
    (
        "palenight",
        &[
            (0xe0e2ed, 0x292d3e),
            (0x10131b, 0xfafafa),
            (0xc2c6d6, 0x8796b0),
            (0x181b23, 0xfafafa),
            (0x1d2027, 0xf5f5f5),
            (0x0b0e15, 0xe7e7e8),
            (0x424754, 0xe0e0e0),
            (0x8f9bb4, 0x8796b0),
            (0x8c909f, 0x8796b0),
            (0x747a8d, 0x8796b0),
            (0x62dcad, 0x91b859),
            (0xffb4a1, 0xe53935),
            (0xf6c36b, 0xffb300),
            (0xadc6ff, 0xf4511e),
            (0x9d7cd8, 0xa854f2),
            (0xf5a742, 0xf4511e),
            (0x7fd88f, 0x91b859),
            (0xfab283, 0x4976eb),
            (0x56b6c2, 0x00acc1),
            (0xeeeeee, 0x292d3e),
            (0x808080, 0x8796b0),
            (0x173327, 0xe8f5e9),
            (0x3d201a, 0xffebee),
            (0x5d1805, 0xfafafa),
            (0xe5c07b, 0xffb300),
            (0xb35e64, 0xe53935),
            (0xb48f4a, 0xffb300),
            (0x4fa884, 0x91b859),
            (0x5d8ec2, 0xf4511e),
            (0x828bb8, 0x00acc1),
            (0xb8db87, 0x91b859),
            (0xe26a75, 0xe53935),
            (0xe06c75, 0x292d3e),
        ],
    ),
    (
        "rosepine",
        &[
            (0xe0e2ed, 0x575279),
            (0x10131b, 0xfaf4ed),
            (0xc2c6d6, 0x9893a5),
            (0x181b23, 0xfaf4ed),
            (0x1d2027, 0xfffaf3),
            (0x0b0e15, 0xf2e9e1),
            (0x424754, 0xdfdad9),
            (0x8f9bb4, 0x9893a5),
            (0x8c909f, 0x9893a5),
            (0x747a8d, 0x9893a5),
            (0x62dcad, 0x286983),
            (0xffb4a1, 0xb4637a),
            (0xf6c36b, 0xea9d34),
            (0xadc6ff, 0x56949f),
            (0x9d7cd8, 0x907aa9),
            (0xf5a742, 0xb4637a),
            (0x7fd88f, 0x286983),
            (0xfab283, 0x31748f),
            (0x56b6c2, 0xd7827e),
            (0xeeeeee, 0x575279),
            (0x808080, 0xdfdad9),
            (0x173327, 0xe5f2f3),
            (0x3d201a, 0xfce5e8),
            (0x5d1805, 0xfaf4ed),
            (0xe5c07b, 0xea9d34),
            (0xb35e64, 0xb4637a),
            (0xb48f4a, 0xea9d34),
            (0x4fa884, 0x286983),
            (0x5d8ec2, 0x56949f),
            (0x828bb8, 0x907aa9),
            (0xb8db87, 0x286983),
            (0xe26a75, 0xb4637a),
            (0xe06c75, 0x575279),
        ],
    ),
    (
        "solarized",
        &[
            (0xe0e2ed, 0x657b83),
            (0x10131b, 0xfdf6e3),
            (0xc2c6d6, 0x93a1a1),
            (0x181b23, 0xfdf6e3),
            (0x1d2027, 0xeee8d5),
            (0x0b0e15, 0xeee8d5),
            (0x424754, 0xeee8d5),
            (0x8f9bb4, 0x93a1a1),
            (0x8c909f, 0x93a1a1),
            (0x747a8d, 0x93a1a1),
            (0x62dcad, 0x859900),
            (0xffb4a1, 0xdc322f),
            (0xf6c36b, 0xb58900),
            (0xadc6ff, 0xcb4b16),
            (0x9d7cd8, 0x268bd2),
            (0xf5a742, 0xcb4b16),
            (0x7fd88f, 0x859900),
            (0xfab283, 0x2aa198),
            (0x56b6c2, 0x6c71c4),
            (0xeeeeee, 0x657b83),
            (0x808080, 0x93a1a1),
            (0x173327, 0xeee8d5),
            (0x3d201a, 0xeee8d5),
            (0x5d1805, 0xfdf6e3),
            (0xe5c07b, 0xb58900),
            (0xb35e64, 0xdc322f),
            (0xb48f4a, 0xb58900),
            (0x4fa884, 0x859900),
            (0x5d8ec2, 0xcb4b16),
            (0x828bb8, 0x93a1a1),
            (0xb8db87, 0x859900),
            (0xe26a75, 0xdc322f),
            (0xe06c75, 0x2aa198),
        ],
    ),
    (
        "synthwave84",
        &[
            (0xe0e2ed, 0x262335),
            (0x10131b, 0xfafafa),
            (0xc2c6d6, 0x5c5c8a),
            (0x181b23, 0xfafafa),
            (0x1d2027, 0xf5f5f5),
            (0x0b0e15, 0xeeeeee),
            (0x424754, 0xe0e0e0),
            (0x8f9bb4, 0x5c5c8a),
            (0x8c909f, 0x5c5c8a),
            (0x747a8d, 0x5c5c8a),
            (0x62dcad, 0x4caf50),
            (0xffb4a1, 0xf44336),
            (0xf6c36b, 0xff9800),
            (0xadc6ff, 0xff5722),
            (0x9d7cd8, 0xe91e63),
            (0xf5a742, 0xff5722),
            (0x7fd88f, 0x4caf50),
            (0xfab283, 0x00bcd4),
            (0x56b6c2, 0x9c27b0),
            (0xeeeeee, 0x262335),
            (0x808080, 0xe0e0e0),
            (0x173327, 0xe8f5e9),
            (0x3d201a, 0xffebee),
            (0x5d1805, 0xfafafa),
            (0xe5c07b, 0xff9800),
            (0xb35e64, 0xf44336),
            (0xb48f4a, 0xff9800),
            (0x4fa884, 0x4caf50),
            (0x5d8ec2, 0xff5722),
            (0x828bb8, 0x9c27b0),
            (0xb8db87, 0x4caf50),
            (0xe26a75, 0xf44336),
            (0xe06c75, 0x262335),
        ],
    ),
    (
        "tokyonight",
        &[
            (0xe0e2ed, 0x3760bf),
            (0x10131b, 0xe1e2e7),
            (0xc2c6d6, 0x8990a3),
            (0x181b23, 0xe1e2e7),
            (0x1d2027, 0xd5d6db),
            (0x0b0e15, 0xc8c9ce),
            (0x424754, 0x737a8c),
            (0x8f9bb4, 0x8990a3),
            (0x8c909f, 0x8990a3),
            (0x747a8d, 0x8990a3),
            (0x62dcad, 0x587539),
            (0xffb4a1, 0xf52a65),
            (0xf6c36b, 0xb15c00),
            (0xadc6ff, 0x2e7de9),
            (0x9d7cd8, 0x9854f1),
            (0xf5a742, 0xb15c00),
            (0x7fd88f, 0x587539),
            (0xfab283, 0x2e7de9),
            (0x56b6c2, 0x007197),
            (0xeeeeee, 0x3760bf),
            (0x808080, 0x8990a3),
            (0x173327, 0xc5d5c5),
            (0x3d201a, 0xe7c8cb),
            (0x5d1805, 0xe1e2e7),
            (0xe5c07b, 0x8c6c3e),
            (0xb35e64, 0xf52a65),
            (0xb48f4a, 0xb15c00),
            (0x4fa884, 0x587539),
            (0x5d8ec2, 0x2e7de9),
            (0x828bb8, 0x7086b5),
            (0xb8db87, 0x4db380),
            (0xe26a75, 0xf52a65),
            (0xe06c75, 0xf52a65),
        ],
    ),
    (
        "vercel",
        &[
            (0xe0e2ed, 0x171717),
            (0x10131b, 0xffffff),
            (0xc2c6d6, 0x666666),
            (0x181b23, 0xffffff),
            (0x1d2027, 0xfafafa),
            (0x0b0e15, 0xeaeaea),
            (0x424754, 0xeaeaea),
            (0x8f9bb4, 0x666666),
            (0x8c909f, 0x666666),
            (0x747a8d, 0x666666),
            (0x62dcad, 0x388e3c),
            (0xffb4a1, 0xdc3545),
            (0xf6c36b, 0xff9500),
            (0xadc6ff, 0x0070f3),
            (0x9d7cd8, 0x8e4ec6),
            (0xf5a742, 0xe93d82),
            (0x7fd88f, 0x46a758),
            (0xfab283, 0x0070f3),
            (0x56b6c2, 0x12a594),
            (0xeeeeee, 0x171717),
            (0x808080, 0x999999),
            (0x173327, 0xd6f5d6),
            (0x3d201a, 0xffe5e5),
            (0x5d1805, 0xffffff),
            (0xe5c07b, 0xffb224),
            (0xb35e64, 0xdc3545),
            (0xb48f4a, 0xff9500),
            (0x4fa884, 0x388e3c),
            (0x5d8ec2, 0x0070f3),
            (0x828bb8, 0x666666),
            (0xb8db87, 0x46a758),
            (0xe26a75, 0xe5484d),
            (0xe06c75, 0x0070f3),
        ],
    ),
    (
        "vesper",
        &[
            (0xe0e2ed, 0x101010),
            (0x10131b, 0xffffff),
            (0xc2c6d6, 0xa0a0a0),
            (0x181b23, 0xffffff),
            (0x1d2027, 0xf0f0f0),
            (0x0b0e15, 0xe0e0e0),
            (0x424754, 0xd0d0d0),
            (0x8f9bb4, 0xa0a0a0),
            (0x8c909f, 0xa0a0a0),
            (0x747a8d, 0xa0a0a0),
            (0x62dcad, 0x99ffe4),
            (0xffb4a1, 0xff8080),
            (0xf6c36b, 0xffc799),
            (0xadc6ff, 0xffc799),
            (0x9d7cd8, 0xffc799),
            (0xf5a742, 0x101010),
            (0x7fd88f, 0xa0a0a0),
            (0xfab283, 0xffc799),
            (0x56b6c2, 0xa0a0a0),
            (0xeeeeee, 0x101010),
            (0x808080, 0x65737e),
            (0x173327, 0xe8f5e8),
            (0x3d201a, 0xf5e8e8),
            (0x5d1805, 0xffffff),
            (0xe5c07b, 0x101010),
            (0xb35e64, 0xff8080),
            (0xb48f4a, 0xffc799),
            (0x4fa884, 0x99ffe4),
            (0x5d8ec2, 0xffc799),
            (0x828bb8, 0xa0a0a0),
            (0xb8db87, 0x99ffe4),
            (0xe26a75, 0xff8080),
            (0xe06c75, 0x101010),
        ],
    ),
    (
        "zenburn",
        &[
            (0xe0e2ed, 0x3f3f3f),
            (0x10131b, 0xffffef),
            (0xc2c6d6, 0x6f6f6f),
            (0x181b23, 0xffffef),
            (0x1d2027, 0xf5f5e5),
            (0x0b0e15, 0xebebdb),
            (0x424754, 0xd0d0c0),
            (0x8f9bb4, 0x6f6f6f),
            (0x8c909f, 0x6f6f6f),
            (0x747a8d, 0x6f6f6f),
            (0x62dcad, 0x5f8f5f),
            (0xffb4a1, 0x8f5f5f),
            (0xf6c36b, 0x8f8f5f),
            (0xadc6ff, 0x8f7f5f),
            (0x9d7cd8, 0x8f8f5f),
            (0xf5a742, 0x8f7f5f),
            (0x7fd88f, 0x5f8f5f),
            (0xfab283, 0x5f7f8f),
            (0x56b6c2, 0x5f8f8f),
            (0xeeeeee, 0x3f3f3f),
            (0x808080, 0x6f6f6f),
            (0x173327, 0xefffef),
            (0x3d201a, 0xffefef),
            (0x5d1805, 0xffffef),
            (0xe5c07b, 0x8f8f5f),
            (0xb35e64, 0x8f5f5f),
            (0xb48f4a, 0x8f8f5f),
            (0x4fa884, 0x5f8f5f),
            (0x5d8ec2, 0x8f7f5f),
            (0x828bb8, 0x5f8f8f),
            (0xb8db87, 0x5f8f5f),
            (0xe26a75, 0x8f5f5f),
            (0xe06c75, 0x3f3f3f),
        ],
    ),
];

pub(crate) const THEMES: &[(&str, &[(u32, u32)])] = &[
    (
        "aura",
        &[
            (0xe0e2ed, 0xedecee),
            (0x10131b, 0x0f0f0f),
            (0xc2c6d6, 0x6d6d6d),
            (0x181b23, 0x0f0f0f),
            (0x1d2027, 0x15141b),
            (0x0b0e15, 0x15141b),
            (0x424754, 0x2d2d2d),
            (0x8f9bb4, 0x6d6d6d),
            (0x8c909f, 0x6d6d6d),
            (0x747a8d, 0x6d6d6d),
            (0x62dcad, 0x61ffca),
            (0xffb4a1, 0xff6767),
            (0xf6c36b, 0xffca85),
            (0xadc6ff, 0xa277ff),
            (0x9d7cd8, 0xa277ff),
            (0xf5a742, 0xa277ff),
            (0x7fd88f, 0x61ffca),
            (0xfab283, 0xa277ff),
            (0x56b6c2, 0xa277ff),
            (0xeeeeee, 0xedecee),
            (0x808080, 0x6d6d6d),
            (0x173327, 0x162620),
            (0x3d201a, 0x26161a),
            (0x5d1805, 0x0f0f0f),
            (0xe5c07b, 0xa277ff),
            (0xb35e64, 0xff6767),
            (0xb48f4a, 0xffca85),
            (0x4fa884, 0x61ffca),
            (0x5d8ec2, 0xa277ff),
            (0x828bb8, 0x6d6d6d),
            (0xb8db87, 0x61ffca),
            (0xe26a75, 0xff6767),
            (0xe06c75, 0xa277ff),
        ],
    ),
    (
        "ayu",
        &[
            (0xe0e2ed, 0xbfbdb6),
            (0x10131b, 0x0b0e14),
            (0xc2c6d6, 0x565b66),
            (0x181b23, 0x0b0e14),
            (0x1d2027, 0x0f131a),
            (0x0b0e15, 0x0d1017),
            (0x424754, 0x6c7380),
            (0x8f9bb4, 0x565b66),
            (0x8c909f, 0x565b66),
            (0x747a8d, 0x565b66),
            (0x62dcad, 0x7fd962),
            (0xffb4a1, 0xd95757),
            (0xf6c36b, 0xe6b673),
            (0xadc6ff, 0x39bae6),
            (0x9d7cd8, 0xd2a6ff),
            (0xf5a742, 0xffb454),
            (0x7fd88f, 0xaad94c),
            (0xfab283, 0x59c2ff),
            (0x56b6c2, 0x39bae6),
            (0xeeeeee, 0xbfbdb6),
            (0x808080, 0x565b66),
            (0x5d1805, 0x0b0e14),
            (0xe5c07b, 0xe6b673),
            (0xb35e64, 0xd95757),
            (0xb48f4a, 0xe6b673),
            (0x4fa884, 0x7fd962),
            (0x5d8ec2, 0x39bae6),
            (0x828bb8, 0xacb6bf),
            (0xb8db87, 0xaad94c),
            (0xe26a75, 0xf07178),
            (0xe06c75, 0x59c2ff),
        ],
    ),
    (
        "carbonfox",
        &[
            (0xe0e2ed, 0xf2f4f8),
            (0x10131b, 0x161616),
            (0xc2c6d6, 0x7d848f),
            (0x181b23, 0x161616),
            (0x1d2027, 0x1a1a1a),
            (0x0b0e15, 0x1e1e1e),
            (0x424754, 0x303030),
            (0x8f9bb4, 0x7d848f),
            (0x8c909f, 0x7d848f),
            (0x747a8d, 0x7d848f),
            (0x62dcad, 0x25be6a),
            (0xffb4a1, 0xee5396),
            (0xf6c36b, 0xf1c21b),
            (0xadc6ff, 0x78a9ff),
            (0x9d7cd8, 0x8cb6ff),
            (0xf5a742, 0xffffff),
            (0x7fd88f, 0x25be6a),
            (0xfab283, 0x33b1ff),
            (0x56b6c2, 0x33b1ff),
            (0xeeeeee, 0xa9afbc),
            (0x808080, 0x303030),
            (0x173327, 0x0f2418),
            (0x3d201a, 0x2a1216),
            (0x5d1805, 0x161616),
            (0xe5c07b, 0x08bdba),
            (0xb35e64, 0xee5396),
            (0xb48f4a, 0xf1c21b),
            (0x4fa884, 0x25be6a),
            (0x5d8ec2, 0x78a9ff),
            (0x828bb8, 0x78a9ff),
            (0xb8db87, 0x7dffaa),
            (0xe26a75, 0xff9999),
            (0xe06c75, 0xdfdfe0),
        ],
    ),
    (
        "catppuccin",
        &[
            (0xe0e2ed, 0xcdd6f4),
            (0x10131b, 0x1e1e2e),
            (0xc2c6d6, 0x9399b2),
            (0x181b23, 0x1e1e2e),
            (0x1d2027, 0x181825),
            (0x0b0e15, 0x11111b),
            (0x424754, 0x313244),
            (0x8f9bb4, 0x9399b2),
            (0x8c909f, 0x9399b2),
            (0x747a8d, 0x9399b2),
            (0x62dcad, 0xa6e3a1),
            (0xffb4a1, 0xf38ba8),
            (0xf6c36b, 0xf9e2af),
            (0xadc6ff, 0x94e2d5),
            (0x9d7cd8, 0xcba6f7),
            (0xf5a742, 0xfab387),
            (0x7fd88f, 0xa6e3a1),
            (0xfab283, 0x89b4fa),
            (0x56b6c2, 0x89dceb),
            (0xeeeeee, 0xcdd6f4),
            (0x808080, 0xa6adc8),
            (0x173327, 0x1e2a25),
            (0x3d201a, 0x32232a),
            (0x5d1805, 0x1e1e2e),
            (0xe5c07b, 0xf9e2af),
            (0xb35e64, 0xf38ba8),
            (0xb48f4a, 0xf9e2af),
            (0x4fa884, 0xa6e3a1),
            (0x5d8ec2, 0x94e2d5),
            (0x828bb8, 0xfab387),
            (0xb8db87, 0xa6e3a1),
            (0xe26a75, 0xf38ba8),
            (0xe06c75, 0xf38ba8),
        ],
    ),
    (
        "catppuccin-frappe",
        &[
            (0xe0e2ed, 0xc6d0f5),
            (0x10131b, 0x303446),
            (0xc2c6d6, 0x949cb8),
            (0x181b23, 0x303446),
            (0x1d2027, 0x292c3c),
            (0x0b0e15, 0x232634),
            (0x424754, 0x414559),
            (0x8f9bb4, 0x949cb8),
            (0x8c909f, 0x949cb8),
            (0x747a8d, 0x949cb8),
            (0x62dcad, 0xa6d189),
            (0xffb4a1, 0xe78284),
            (0xf6c36b, 0xe5c890),
            (0xadc6ff, 0x81c8be),
            (0x9d7cd8, 0xca9ee6),
            (0xf5a742, 0xef9f76),
            (0x7fd88f, 0xa6d189),
            (0xfab283, 0x8da4e2),
            (0x56b6c2, 0x99d1db),
            (0xeeeeee, 0xc6d0f5),
            (0x808080, 0xa5adce),
            (0x173327, 0x223025),
            (0x3d201a, 0x2f242b),
            (0x5d1805, 0x303446),
            (0xe5c07b, 0xe5c890),
            (0xb35e64, 0xe78284),
            (0xb48f4a, 0xe5c890),
            (0x4fa884, 0xa6d189),
            (0x5d8ec2, 0x81c8be),
            (0x828bb8, 0xef9f76),
            (0xb8db87, 0xa6d189),
            (0xe26a75, 0xe78284),
            (0xe06c75, 0xe78284),
        ],
    ),
    (
        "catppuccin-macchiato",
        &[
            (0xe0e2ed, 0xcad3f5),
            (0x10131b, 0x24273a),
            (0xc2c6d6, 0x939ab7),
            (0x181b23, 0x24273a),
            (0x1d2027, 0x1e2030),
            (0x0b0e15, 0x181926),
            (0x424754, 0x363a4f),
            (0x8f9bb4, 0x939ab7),
            (0x8c909f, 0x939ab7),
            (0x747a8d, 0x939ab7),
            (0x62dcad, 0xa6da95),
            (0xffb4a1, 0xed8796),
            (0xf6c36b, 0xeed49f),
            (0xadc6ff, 0x8bd5ca),
            (0x9d7cd8, 0xc6a0f6),
            (0xf5a742, 0xf5a97f),
            (0x7fd88f, 0xa6da95),
            (0xfab283, 0x8aadf4),
            (0x56b6c2, 0x91d7e3),
            (0xeeeeee, 0xcad3f5),
            (0x808080, 0xa5adcb),
            (0x173327, 0x223025),
            (0x3d201a, 0x2f242b),
            (0x5d1805, 0x24273a),
            (0xe5c07b, 0xeed49f),
            (0xb35e64, 0xed8796),
            (0xb48f4a, 0xeed49f),
            (0x4fa884, 0xa6da95),
            (0x5d8ec2, 0x8bd5ca),
            (0x828bb8, 0xf5a97f),
            (0xb8db87, 0xa6da95),
            (0xe26a75, 0xed8796),
            (0xe06c75, 0xed8796),
        ],
    ),
    (
        "cobalt2",
        &[
            (0xe0e2ed, 0xffffff),
            (0x10131b, 0x193549),
            (0xc2c6d6, 0xadb7c9),
            (0x181b23, 0x193549),
            (0x1d2027, 0x122738),
            (0x0b0e15, 0x1f4662),
            (0x424754, 0x1f4662),
            (0x8f9bb4, 0xadb7c9),
            (0x8c909f, 0xadb7c9),
            (0x747a8d, 0xadb7c9),
            (0x62dcad, 0x9eff80),
            (0xffb4a1, 0xff0088),
            (0xf6c36b, 0xffc600),
            (0xadc6ff, 0xff9d00),
            (0x9d7cd8, 0xffc600),
            (0xf5a742, 0xff628c),
            (0x7fd88f, 0x9eff80),
            (0xfab283, 0x0088ff),
            (0x56b6c2, 0x2affdf),
            (0xeeeeee, 0xffffff),
            (0x808080, 0x2d5a7b),
            (0x173327, 0x1a3a2a),
            (0x3d201a, 0x3a1a2a),
            (0x5d1805, 0x193549),
            (0xe5c07b, 0x2affdf),
            (0xb35e64, 0xff0088),
            (0xb48f4a, 0xffc600),
            (0x4fa884, 0x9eff80),
            (0x5d8ec2, 0xff9d00),
            (0x828bb8, 0x2affdf),
            (0xb8db87, 0xb9ff9f),
            (0xe26a75, 0xff5fb3),
            (0xe06c75, 0xffffff),
        ],
    ),
    (
        "cursor",
        &[
            (0xe0e2ed, 0xe4e4e4),
            (0x10131b, 0x181818),
            (0xc2c6d6, 0xe4e4e4),
            (0x181b23, 0x181818),
            (0x1d2027, 0x141414),
            (0x0b0e15, 0x262626),
            (0x424754, 0xe4e4e4),
            (0x8f9bb4, 0xe4e4e4),
            (0x8c909f, 0xe4e4e4),
            (0x747a8d, 0xe4e4e4),
            (0x62dcad, 0x3fa266),
            (0xffb4a1, 0xe34671),
            (0xf6c36b, 0xf1b467),
            (0xadc6ff, 0x81a1c1),
            (0x9d7cd8, 0xaaa0fa),
            (0xf5a742, 0xf8c762),
            (0x7fd88f, 0xe394dc),
            (0xfab283, 0xe4e4e4),
            (0x56b6c2, 0x81a1c1),
            (0xeeeeee, 0xe4e4e4),
            (0x808080, 0xe4e4e4),
            (0x173327, 0x3fa266),
            (0x3d201a, 0xb80049),
            (0x5d1805, 0x181818),
            (0xe5c07b, 0xefb080),
            (0xb35e64, 0xe34671),
            (0xb48f4a, 0xf1b467),
            (0x4fa884, 0x3fa266),
            (0x5d8ec2, 0x81a1c1),
            (0x828bb8, 0xe4e4e4),
            (0xb8db87, 0x70b489),
            (0xe26a75, 0xfc6b83),
            (0xe06c75, 0xe4e4e4),
        ],
    ),
    (
        "dracula",
        &[
            (0xe0e2ed, 0xf8f8f2),
            (0x10131b, 0x282a36),
            (0xc2c6d6, 0x6272a4),
            (0x181b23, 0x282a36),
            (0x1d2027, 0x21222c),
            (0x0b0e15, 0x44475a),
            (0x424754, 0x44475a),
            (0x8f9bb4, 0x6272a4),
            (0x8c909f, 0x6272a4),
            (0x747a8d, 0x6272a4),
            (0x62dcad, 0x50fa7b),
            (0xffb4a1, 0xff5555),
            (0xf6c36b, 0xf1fa8c),
            (0xadc6ff, 0xffb86c),
            (0x9d7cd8, 0xbd93f9),
            (0xf5a742, 0xffb86c),
            (0x7fd88f, 0x50fa7b),
            (0xfab283, 0xbd93f9),
            (0x56b6c2, 0xff79c6),
            (0xeeeeee, 0xf8f8f2),
            (0x808080, 0x6272a4),
            (0x173327, 0x1a3a1a),
            (0x3d201a, 0x3a1a1a),
            (0x5d1805, 0x282a36),
            (0xe5c07b, 0x8be9fd),
            (0xb35e64, 0xff5555),
            (0xb48f4a, 0xf1fa8c),
            (0x4fa884, 0x50fa7b),
            (0x5d8ec2, 0xffb86c),
            (0x828bb8, 0x6272a4),
            (0xb8db87, 0x50fa7b),
            (0xe26a75, 0xff5555),
            (0xe06c75, 0xf8f8f2),
        ],
    ),
    (
        "everforest",
        &[
            (0xe0e2ed, 0xd3c6aa),
            (0x10131b, 0x2d353b),
            (0xc2c6d6, 0x7a8478),
            (0x181b23, 0x2d353b),
            (0x1d2027, 0x333c43),
            (0x0b0e15, 0x343f44),
            (0x424754, 0x859289),
            (0x8f9bb4, 0x7a8478),
            (0x8c909f, 0x7a8478),
            (0x747a8d, 0x7a8478),
            (0x62dcad, 0xa7c080),
            (0xffb4a1, 0xe67e80),
            (0xf6c36b, 0xe69875),
            (0xadc6ff, 0x83c092),
            (0x9d7cd8, 0xd699b6),
            (0xf5a742, 0xe69875),
            (0x7fd88f, 0xa7c080),
            (0xfab283, 0xa7c080),
            (0x56b6c2, 0x83c092),
            (0xeeeeee, 0xd3c6aa),
            (0x808080, 0x7a8478),
            (0x5d1805, 0x2d353b),
            (0xe5c07b, 0xdbbc7f),
            (0xb35e64, 0xe67e80),
            (0xb48f4a, 0xe69875),
            (0x4fa884, 0xa7c080),
            (0x5d8ec2, 0x83c092),
            (0xe06c75, 0xe67e80),
        ],
    ),
    (
        "flexoki",
        &[
            (0xe0e2ed, 0xcecdc3),
            (0x10131b, 0x100f0f),
            (0xc2c6d6, 0x6f6e69),
            (0x181b23, 0x100f0f),
            (0x1d2027, 0x1c1b1a),
            (0x0b0e15, 0x282726),
            (0x424754, 0x575653),
            (0x8f9bb4, 0x6f6e69),
            (0x8c909f, 0x6f6e69),
            (0x747a8d, 0x6f6e69),
            (0x62dcad, 0x879a39),
            (0xffb4a1, 0xd14d41),
            (0xf6c36b, 0xda702c),
            (0xadc6ff, 0x3aa99f),
            (0x9d7cd8, 0x8b7ec8),
            (0xf5a742, 0xda702c),
            (0x7fd88f, 0x3aa99f),
            (0xfab283, 0xda702c),
            (0x56b6c2, 0x3aa99f),
            (0xeeeeee, 0xcecdc3),
            (0x808080, 0x6f6e69),
            (0x173327, 0x152515),
            (0x3d201a, 0x251515),
            (0x5d1805, 0x100f0f),
            (0xe5c07b, 0xd0a215),
            (0xb35e64, 0xd14d41),
            (0xb48f4a, 0xda702c),
            (0x4fa884, 0x879a39),
            (0x5d8ec2, 0x3aa99f),
            (0x828bb8, 0x4385be),
            (0xb8db87, 0x879a39),
            (0xe26a75, 0xd14d41),
            (0xe06c75, 0x4385be),
        ],
    ),
    (
        "github",
        &[
            (0xe0e2ed, 0xc9d1d9),
            (0x10131b, 0x0d1117),
            (0xc2c6d6, 0x8b949e),
            (0x181b23, 0x0d1117),
            (0x1d2027, 0x010409),
            (0x0b0e15, 0x161b22),
            (0x424754, 0x30363d),
            (0x8f9bb4, 0x8b949e),
            (0x8c909f, 0x8b949e),
            (0x747a8d, 0x8b949e),
            (0x62dcad, 0x3fb950),
            (0xffb4a1, 0xf85149),
            (0xf6c36b, 0xe3b341),
            (0xadc6ff, 0xd29922),
            (0x9d7cd8, 0x58a6ff),
            (0xf5a742, 0xd29922),
            (0x7fd88f, 0xff7b72),
            (0xfab283, 0x58a6ff),
            (0x56b6c2, 0x39c5cf),
            (0xeeeeee, 0xc9d1d9),
            (0x808080, 0x30363d),
            (0x173327, 0x033a16),
            (0x3d201a, 0x67060c),
            (0x5d1805, 0x0d1117),
            (0xe5c07b, 0xd29922),
            (0xb35e64, 0xf85149),
            (0xb48f4a, 0xe3b341),
            (0x4fa884, 0x3fb950),
            (0x5d8ec2, 0xd29922),
            (0x828bb8, 0x58a6ff),
            (0xb8db87, 0x3fb950),
            (0xe26a75, 0xf85149),
            (0xe06c75, 0xd29922),
        ],
    ),
    (
        "gruvbox",
        &[
            (0xe0e2ed, 0xebdbb2),
            (0x10131b, 0x282828),
            (0xc2c6d6, 0x928374),
            (0x181b23, 0x282828),
            (0x1d2027, 0x3c3836),
            (0x0b0e15, 0x504945),
            (0x424754, 0x665c54),
            (0x8f9bb4, 0x928374),
            (0x8c909f, 0x928374),
            (0x747a8d, 0x928374),
            (0x62dcad, 0xb8bb26),
            (0xffb4a1, 0xfb4934),
            (0xf6c36b, 0xfe8019),
            (0xadc6ff, 0xfabd2f),
            (0x9d7cd8, 0x83a598),
            (0xf5a742, 0xfe8019),
            (0x7fd88f, 0xfabd2f),
            (0xfab283, 0x83a598),
            (0x56b6c2, 0xb8bb26),
            (0xeeeeee, 0xebdbb2),
            (0x808080, 0x928374),
            (0x173327, 0x2a2827),
            (0x3d201a, 0x2a2222),
            (0x5d1805, 0x282828),
            (0xe5c07b, 0x8ec07c),
            (0xb35e64, 0xfb4934),
            (0xb48f4a, 0xfe8019),
            (0x4fa884, 0xb8bb26),
            (0x5d8ec2, 0xfabd2f),
            (0x828bb8, 0x689d6a),
            (0xb8db87, 0xb8bb26),
            (0xe26a75, 0xfb4934),
            (0xe06c75, 0x83a598),
        ],
    ),
    (
        "high-contrast",
        &[
            (0xe0e2ed, 0xffffff),
            (0x10131b, 0x000000),
            (0xc2c6d6, 0xd0d0d0),
            (0x181b23, 0x000000),
            (0x1d2027, 0x0d0d0d),
            (0x0b0e15, 0x1a1a1a),
            (0x424754, 0xb0b0b0),
            (0x8f9bb4, 0xb0b0b0),
            (0x8c909f, 0xd0d0d0),
            (0x747a8d, 0xb0b0b0),
            (0x62dcad, 0x00ff15),
            (0xffb4a1, 0xff8a8a),
            (0xf6c36b, 0xffd400),
            (0xadc6ff, 0x69afff),
            (0x9d7cd8, 0xe28aff),
            (0xf5a742, 0xff8f2e),
            (0x7fd88f, 0x00ff15),
            (0xfab283, 0x69afff),
            (0x56b6c2, 0x00eaff),
            (0xeeeeee, 0xffffff),
            (0x808080, 0xb0b0b0),
            (0x173327, 0x001a02),
            (0x3d201a, 0x1a0e0e),
            (0x5d1805, 0x000000),
            (0xe5c07b, 0xffd400),
            (0xb35e64, 0xff8a8a),
            (0xb48f4a, 0xffd400),
            (0x4fa884, 0x00ff15),
            (0x5d8ec2, 0x69afff),
            (0x828bb8, 0x00eaff),
            (0xb8db87, 0x00ff15),
            (0xe26a75, 0xff8a8a),
            (0xe06c75, 0xff8a8a),
        ],
    ),
    (
        "kanagawa",
        &[
            (0xe0e2ed, 0xdcd7ba),
            (0x10131b, 0x1f1f28),
            (0xc2c6d6, 0x727169),
            (0x181b23, 0x1f1f28),
            (0x1d2027, 0x2a2a37),
            (0x0b0e15, 0x363646),
            (0x424754, 0x54546d),
            (0x8f9bb4, 0x727169),
            (0x8c909f, 0x727169),
            (0x747a8d, 0x727169),
            (0x62dcad, 0x98bb6c),
            (0xffb4a1, 0xe82424),
            (0xf6c36b, 0xd7a657),
            (0xadc6ff, 0x76946a),
            (0x9d7cd8, 0x957fb8),
            (0xf5a742, 0xd7a657),
            (0x7fd88f, 0x98bb6c),
            (0xfab283, 0x7e9cd8),
            (0x56b6c2, 0x76946a),
            (0xeeeeee, 0xdcd7ba),
            (0x808080, 0x727169),
            (0x173327, 0x202820),
            (0x3d201a, 0x2d1c1c),
            (0x5d1805, 0x1f1f28),
            (0xe5c07b, 0xc38d9d),
            (0xb35e64, 0xe82424),
            (0xb48f4a, 0xd7a657),
            (0x4fa884, 0x98bb6c),
            (0x5d8ec2, 0x76946a),
            (0x828bb8, 0x2d4f67),
            (0xb8db87, 0xa9d977),
            (0xe26a75, 0xf24a4a),
            (0xe06c75, 0xdcd7ba),
        ],
    ),
    (
        "lucent-orng",
        &[
            (0xe0e2ed, 0xeeeeee),
            (0x10131b, 0x000000),
            (0xc2c6d6, 0x808080),
            (0x181b23, 0x000000),
            (0x1d2027, 0x000000),
            (0x0b0e15, 0x000000),
            (0x424754, 0xec5b2b),
            (0x8f9bb4, 0x808080),
            (0x8c909f, 0x808080),
            (0x747a8d, 0x808080),
            (0x62dcad, 0x6ba1e6),
            (0xffb4a1, 0xe06c75),
            (0xf6c36b, 0xec5b2b),
            (0xadc6ff, 0x56b6c2),
            (0x9d7cd8, 0xec5b2b),
            (0xf5a742, 0xee7948),
            (0x7fd88f, 0x6ba1e6),
            (0xfab283, 0xec5b2b),
            (0x173327, 0x000000),
            (0x3d201a, 0x000000),
            (0xb35e64, 0xe06c75),
            (0xb48f4a, 0xec5b2b),
            (0x4fa884, 0x6ba1e6),
            (0x5d8ec2, 0x56b6c2),
            (0xb8db87, 0x6ba1e6),
        ],
    ),
    (
        "material",
        &[
            (0xe0e2ed, 0xeeffff),
            (0x10131b, 0x263238),
            (0xc2c6d6, 0x546e7a),
            (0x181b23, 0x263238),
            (0x1d2027, 0x1e272c),
            (0x0b0e15, 0x37474f),
            (0x424754, 0x37474f),
            (0x8f9bb4, 0x546e7a),
            (0x8c909f, 0x546e7a),
            (0x747a8d, 0x546e7a),
            (0x62dcad, 0xc3e88d),
            (0xffb4a1, 0xf07178),
            (0xf6c36b, 0xffcb6b),
            (0xadc6ff, 0xffcb6b),
            (0x9d7cd8, 0x82aaff),
            (0xf5a742, 0xffcb6b),
            (0x7fd88f, 0xc3e88d),
            (0xfab283, 0x82aaff),
            (0x56b6c2, 0xc792ea),
            (0xeeeeee, 0xeeffff),
            (0x808080, 0x37474f),
            (0x173327, 0x2e3c2b),
            (0x3d201a, 0x3c2b2b),
            (0x5d1805, 0x263238),
            (0xe5c07b, 0xffcb6b),
            (0xb35e64, 0xf07178),
            (0xb48f4a, 0xffcb6b),
            (0x4fa884, 0xc3e88d),
            (0x5d8ec2, 0xffcb6b),
            (0x828bb8, 0x89ddff),
            (0xb8db87, 0xc3e88d),
            (0xe26a75, 0xf07178),
            (0xe06c75, 0xeeffff),
        ],
    ),
    (
        "matrix",
        &[
            (0xe0e2ed, 0x62ff94),
            (0x10131b, 0x0a0e0a),
            (0xc2c6d6, 0x8ca391),
            (0x181b23, 0x0a0e0a),
            (0x1d2027, 0x0e130d),
            (0x0b0e15, 0x141c12),
            (0x424754, 0x1e2a1b),
            (0x8f9bb4, 0x8ca391),
            (0x8c909f, 0x8ca391),
            (0x747a8d, 0x8ca391),
            (0x62dcad, 0x62ff94),
            (0xffb4a1, 0xff4b4b),
            (0xf6c36b, 0xe6ff57),
            (0xadc6ff, 0x30b3ff),
            (0x9d7cd8, 0x00efff),
            (0xf5a742, 0xe6ff57),
            (0x7fd88f, 0x1cc24b),
            (0xfab283, 0x30b3ff),
            (0x56b6c2, 0x24f6d9),
            (0xeeeeee, 0x62ff94),
            (0x808080, 0x8ca391),
            (0x173327, 0x0f1b11),
            (0x3d201a, 0x1b1414),
            (0x5d1805, 0x0a0e0a),
            (0xe5c07b, 0xe6ff57),
            (0xb35e64, 0xff4b4b),
            (0xb48f4a, 0xe6ff57),
            (0x4fa884, 0x62ff94),
            (0x5d8ec2, 0x30b3ff),
            (0x828bb8, 0x30b3ff),
            (0xb8db87, 0x77ffaf),
            (0xe26a75, 0xff7171),
            (0xe06c75, 0x62ff94),
        ],
    ),
    (
        "mercury",
        &[
            (0xe0e2ed, 0xdddde5),
            (0x10131b, 0x171721),
            (0xc2c6d6, 0x9d9da8),
            (0x181b23, 0x171721),
            (0x1d2027, 0x10101a),
            (0x0b0e15, 0x272735),
            (0x424754, 0xb4b7c8),
            (0x8f9bb4, 0x9d9da8),
            (0x8c909f, 0x9d9da8),
            (0x747a8d, 0x9d9da8),
            (0x62dcad, 0x77c599),
            (0xffb4a1, 0xfc92b4),
            (0xf6c36b, 0xfc9b6f),
            (0xadc6ff, 0x77becf),
            (0x9d7cd8, 0xffffff),
            (0xf5a742, 0xf4f5f9),
            (0x7fd88f, 0x77c599),
            (0xfab283, 0xffffff),
            (0x56b6c2, 0xa7b6f8),
            (0xeeeeee, 0xdddde5),
            (0x808080, 0xb4b7c8),
            (0x173327, 0x77c599),
            (0x3d201a, 0xfc92b4),
            (0x5d1805, 0x171721),
            (0xe5c07b, 0x77becf),
            (0xb35e64, 0xfc92b4),
            (0xb48f4a, 0xfc9b6f),
            (0x4fa884, 0x77c599),
            (0x5d8ec2, 0x77becf),
            (0x828bb8, 0x9d9da8),
            (0xb8db87, 0x77c599),
            (0xe26a75, 0xfc92b4),
            (0xe06c75, 0x77becf),
        ],
    ),
    (
        "monokai",
        &[
            (0xe0e2ed, 0xf8f8f2),
            (0x10131b, 0x272822),
            (0xc2c6d6, 0x75715e),
            (0x181b23, 0x272822),
            (0x1d2027, 0x1e1f1c),
            (0x0b0e15, 0x3e3d32),
            (0x424754, 0x3e3d32),
            (0x8f9bb4, 0x75715e),
            (0x8c909f, 0x75715e),
            (0x747a8d, 0x75715e),
            (0x62dcad, 0xa6e22e),
            (0xffb4a1, 0xf92672),
            (0xf6c36b, 0xe6db74),
            (0xadc6ff, 0xfd971f),
            (0x9d7cd8, 0xf92672),
            (0xf5a742, 0xfd971f),
            (0x7fd88f, 0xa6e22e),
            (0xfab283, 0x66d9ef),
            (0x56b6c2, 0xae81ff),
            (0xeeeeee, 0xf8f8f2),
            (0x808080, 0x75715e),
            (0x173327, 0x1a3a1a),
            (0x3d201a, 0x3a1a1a),
            (0x5d1805, 0x272822),
            (0xe5c07b, 0x66d9ef),
            (0xb35e64, 0xf92672),
            (0xb48f4a, 0xe6db74),
            (0x4fa884, 0xa6e22e),
            (0x5d8ec2, 0xfd971f),
            (0x828bb8, 0x75715e),
            (0xb8db87, 0xa6e22e),
            (0xe26a75, 0xf92672),
            (0xe06c75, 0xf8f8f2),
        ],
    ),
    (
        "nightowl",
        &[
            (0xe0e2ed, 0xd6deeb),
            (0x10131b, 0x011627),
            (0xc2c6d6, 0x5f7e97),
            (0x181b23, 0x011627),
            (0x1d2027, 0x0b253a),
            (0x0b0e15, 0x0b253a),
            (0x424754, 0x5f7e97),
            (0x8f9bb4, 0x5f7e97),
            (0x8c909f, 0x5f7e97),
            (0x747a8d, 0x5f7e97),
            (0x62dcad, 0xc5e478),
            (0xffb4a1, 0xef5350),
            (0xf6c36b, 0xecc48d),
            (0xadc6ff, 0x82aaff),
            (0x9d7cd8, 0x82aaff),
            (0xf5a742, 0xecc48d),
            (0x7fd88f, 0xc5e478),
            (0xfab283, 0x82aaff),
            (0x56b6c2, 0x82aaff),
            (0xeeeeee, 0xd6deeb),
            (0x808080, 0x5f7e97),
            (0x173327, 0x0a2e1a),
            (0x3d201a, 0x2d1b1b),
            (0x5d1805, 0x011627),
            (0xe5c07b, 0xc5e478),
            (0xb35e64, 0xef5350),
            (0xb48f4a, 0xecc48d),
            (0x4fa884, 0xc5e478),
            (0x5d8ec2, 0x82aaff),
            (0x828bb8, 0x5f7e97),
            (0xb8db87, 0xc5e478),
            (0xe26a75, 0xef5350),
            (0xe06c75, 0xd6deeb),
        ],
    ),
    (
        "nord",
        &[
            (0xe0e2ed, 0xeceff4),
            (0x10131b, 0x2e3440),
            (0xc2c6d6, 0x8b95a7),
            (0x181b23, 0x2e3440),
            (0x1d2027, 0x3b4252),
            (0x0b0e15, 0x434c5e),
            (0x424754, 0x434c5e),
            (0x8f9bb4, 0x8b95a7),
            (0x8c909f, 0x8b95a7),
            (0x747a8d, 0x8b95a7),
            (0x62dcad, 0xa3be8c),
            (0xffb4a1, 0xbf616a),
            (0xf6c36b, 0xd08770),
            (0xadc6ff, 0x88c0d0),
            (0x9d7cd8, 0x88c0d0),
            (0xf5a742, 0xebcb8b),
            (0x7fd88f, 0xa3be8c),
            (0xfab283, 0x88c0d0),
            (0x56b6c2, 0x8fbcbb),
            (0xeeeeee, 0xd8dee9),
            (0x808080, 0x8b95a7),
            (0x173327, 0x3b4252),
            (0x3d201a, 0x3b4252),
            (0x5d1805, 0x2e3440),
            (0xe5c07b, 0x8fbcbb),
            (0xb35e64, 0xbf616a),
            (0xb48f4a, 0xd08770),
            (0x4fa884, 0xa3be8c),
            (0x5d8ec2, 0x88c0d0),
            (0x828bb8, 0x8b95a7),
            (0xb8db87, 0xa3be8c),
            (0xe26a75, 0xbf616a),
            (0xe06c75, 0x8fbcbb),
        ],
    ),
    (
        "one-dark",
        &[
            (0xe0e2ed, 0xabb2bf),
            (0x10131b, 0x282c34),
            (0xc2c6d6, 0x828997),
            (0x181b23, 0x282c34),
            (0x1d2027, 0x21252b),
            (0x0b0e15, 0x353b45),
            (0x424754, 0x393f4a),
            (0x8f9bb4, 0x828997),
            (0x8c909f, 0xabb2bf),
            (0x747a8d, 0x5c6370),
            (0x62dcad, 0x98c379),
            (0xffb4a1, 0xe06c75),
            (0xf6c36b, 0xe5c07b),
            (0xadc6ff, 0x61afef),
            (0x9d7cd8, 0xc678dd),
            (0xf5a742, 0xd19a66),
            (0x7fd88f, 0x98c379),
            (0xfab283, 0x61afef),
            (0xeeeeee, 0xabb2bf),
            (0x808080, 0x5c6370),
            (0x173327, 0x283427),
            (0x3d201a, 0x36292b),
            (0x5d1805, 0x282c34),
            (0xb35e64, 0xe06c75),
            (0xb48f4a, 0xe5c07b),
            (0x4fa884, 0x98c379),
            (0x5d8ec2, 0x61afef),
            (0x828bb8, 0x56b6c2),
            (0xb8db87, 0xaad482),
            (0xe26a75, 0xe8828b),
        ],
    ),
    (
        "one-dark-pro",
        &[
            (0xe0e2ed, 0xabb2bf),
            (0x10131b, 0x282c34),
            (0xc2c6d6, 0x9da5b4),
            (0x181b23, 0x282c34),
            (0x1d2027, 0x21252b),
            (0x0b0e15, 0x323842),
            (0x424754, 0x3e4452),
            (0x8f9bb4, 0x7f848e),
            (0x8c909f, 0x9da5b4),
            (0x747a8d, 0x7f848e),
            (0x62dcad, 0x98c379),
            (0xffb4a1, 0xe06c75),
            (0xf6c36b, 0xd19a66),
            (0xadc6ff, 0x61afef),
            (0x9d7cd8, 0xe06c75),
            (0xf5a742, 0xd19a66),
            (0x7fd88f, 0x98c379),
            (0xfab283, 0xe5c07b),
            (0x56b6c2, 0x61afef),
            (0xeeeeee, 0xabb2bf),
            (0x808080, 0x7f848e),
            (0x173327, 0x253b3b),
            (0x3d201a, 0x3a2d35),
            (0x5d1805, 0x282c34),
            (0xb35e64, 0xe06c75),
            (0xb48f4a, 0xd19a66),
            (0x4fa884, 0x98c379),
            (0x5d8ec2, 0x61afef),
            (0x828bb8, 0x56b6c2),
            (0xb8db87, 0xa5e075),
            (0xe26a75, 0xff616e),
        ],
    ),
    (
        "orng",
        &[
            (0xe0e2ed, 0xeeeeee),
            (0x10131b, 0x0a0a0a),
            (0xc2c6d6, 0x808080),
            (0x181b23, 0x0a0a0a),
            (0x1d2027, 0x141414),
            (0x0b0e15, 0x1e1e1e),
            (0x424754, 0xec5b2b),
            (0x8f9bb4, 0x808080),
            (0x8c909f, 0x808080),
            (0x747a8d, 0x808080),
            (0x62dcad, 0x6ba1e6),
            (0xffb4a1, 0xe06c75),
            (0xf6c36b, 0xec5b2b),
            (0xadc6ff, 0x56b6c2),
            (0x9d7cd8, 0xec5b2b),
            (0xf5a742, 0xee7948),
            (0x7fd88f, 0x6ba1e6),
            (0xfab283, 0xec5b2b),
            (0x173327, 0x162535),
            (0xb35e64, 0xe06c75),
            (0xb48f4a, 0xec5b2b),
            (0x4fa884, 0x6ba1e6),
            (0x5d8ec2, 0x56b6c2),
            (0xb8db87, 0x6ba1e6),
        ],
    ),
    (
        "osaka-jade",
        &[
            (0xe0e2ed, 0xc1c497),
            (0x10131b, 0x111c18),
            (0xc2c6d6, 0x53685b),
            (0x181b23, 0x111c18),
            (0x1d2027, 0x1a2520),
            (0x0b0e15, 0x23372b),
            (0x424754, 0x3d4a44),
            (0x8f9bb4, 0x53685b),
            (0x8c909f, 0x53685b),
            (0x747a8d, 0x53685b),
            (0x62dcad, 0x549e6a),
            (0xffb4a1, 0xff5345),
            (0xf6c36b, 0xe5c736),
            (0xadc6ff, 0x2dd5b7),
            (0x9d7cd8, 0x2dd5b7),
            (0xf5a742, 0xc1c497),
            (0x7fd88f, 0x63b07a),
            (0xfab283, 0x2dd5b7),
            (0x56b6c2, 0x549e6a),
            (0xeeeeee, 0xc1c497),
            (0x808080, 0x53685b),
            (0x173327, 0x121f18),
            (0x3d201a, 0x1f1212),
            (0x5d1805, 0x111c18),
            (0xe5c07b, 0x549e6a),
            (0xb35e64, 0xff5345),
            (0xb48f4a, 0xe5c736),
            (0x4fa884, 0x549e6a),
            (0x5d8ec2, 0x2dd5b7),
            (0x828bb8, 0x2dd5b7),
            (0xb8db87, 0x63b07a),
            (0xe26a75, 0xdb9f9c),
            (0xe06c75, 0xc1c497),
        ],
    ),
    (
        "palenight",
        &[
            (0xe0e2ed, 0xa6accd),
            (0x10131b, 0x292d3e),
            (0xc2c6d6, 0x676e95),
            (0x181b23, 0x292d3e),
            (0x1d2027, 0x1e2132),
            (0x0b0e15, 0x32364a),
            (0x424754, 0x32364a),
            (0x8f9bb4, 0x676e95),
            (0x8c909f, 0x676e95),
            (0x747a8d, 0x676e95),
            (0x62dcad, 0xc3e88d),
            (0xffb4a1, 0xf07178),
            (0xf6c36b, 0xffcb6b),
            (0xadc6ff, 0xf78c6c),
            (0x9d7cd8, 0xc792ea),
            (0xf5a742, 0xf78c6c),
            (0x7fd88f, 0xc3e88d),
            (0xfab283, 0x82aaff),
            (0x56b6c2, 0x89ddff),
            (0xeeeeee, 0xa6accd),
            (0x808080, 0x676e95),
            (0x173327, 0x2e3c2b),
            (0x3d201a, 0x3c2b2b),
            (0x5d1805, 0x292d3e),
            (0xe5c07b, 0xffcb6b),
            (0xb35e64, 0xf07178),
            (0xb48f4a, 0xffcb6b),
            (0x4fa884, 0xc3e88d),
            (0x5d8ec2, 0xf78c6c),
            (0x828bb8, 0x89ddff),
            (0xb8db87, 0xc3e88d),
            (0xe26a75, 0xf07178),
            (0xe06c75, 0xa6accd),
        ],
    ),
    (
        "rosepine",
        &[
            (0xe0e2ed, 0xe0def4),
            (0x10131b, 0x191724),
            (0xc2c6d6, 0x6e6a86),
            (0x181b23, 0x191724),
            (0x1d2027, 0x1f1d2e),
            (0x0b0e15, 0x26233a),
            (0x424754, 0x403d52),
            (0x8f9bb4, 0x6e6a86),
            (0x8c909f, 0x6e6a86),
            (0x747a8d, 0x6e6a86),
            (0x62dcad, 0x31748f),
            (0xffb4a1, 0xeb6f92),
            (0xf6c36b, 0xf6c177),
            (0xadc6ff, 0x9ccfd8),
            (0x9d7cd8, 0xc4a7e7),
            (0xf5a742, 0xeb6f92),
            (0x7fd88f, 0x31748f),
            (0xfab283, 0x9ccfd8),
            (0x56b6c2, 0xebbcba),
            (0xeeeeee, 0xe0def4),
            (0x808080, 0x403d52),
            (0x173327, 0x1f2d3a),
            (0x3d201a, 0x3a1f2d),
            (0x5d1805, 0x191724),
            (0xe5c07b, 0x9ccfd8),
            (0xb35e64, 0xeb6f92),
            (0xb48f4a, 0xf6c177),
            (0x4fa884, 0x31748f),
            (0x5d8ec2, 0x9ccfd8),
            (0x828bb8, 0xc4a7e7),
            (0xb8db87, 0x31748f),
            (0xe26a75, 0xeb6f92),
            (0xe06c75, 0xe0def4),
        ],
    ),
    (
        "solarized",
        &[
            (0xe0e2ed, 0x839496),
            (0x10131b, 0x002b36),
            (0xc2c6d6, 0x586e75),
            (0x181b23, 0x002b36),
            (0x1d2027, 0x073642),
            (0x0b0e15, 0x073642),
            (0x424754, 0x073642),
            (0x8f9bb4, 0x586e75),
            (0x8c909f, 0x586e75),
            (0x747a8d, 0x586e75),
            (0x62dcad, 0x859900),
            (0xffb4a1, 0xdc322f),
            (0xf6c36b, 0xb58900),
            (0xadc6ff, 0xcb4b16),
            (0x9d7cd8, 0x268bd2),
            (0xf5a742, 0xcb4b16),
            (0x7fd88f, 0x859900),
            (0xfab283, 0x268bd2),
            (0x56b6c2, 0x6c71c4),
            (0xeeeeee, 0x839496),
            (0x808080, 0x586e75),
            (0x173327, 0x073642),
            (0x3d201a, 0x073642),
            (0x5d1805, 0x002b36),
            (0xe5c07b, 0xb58900),
            (0xb35e64, 0xdc322f),
            (0xb48f4a, 0xb58900),
            (0x4fa884, 0x859900),
            (0x5d8ec2, 0xcb4b16),
            (0x828bb8, 0x586e75),
            (0xb8db87, 0x859900),
            (0xe26a75, 0xdc322f),
            (0xe06c75, 0x2aa198),
        ],
    ),
    (
        "synthwave84",
        &[
            (0xe0e2ed, 0xffffff),
            (0x10131b, 0x262335),
            (0xc2c6d6, 0x848bbd),
            (0x181b23, 0x262335),
            (0x1d2027, 0x1e1a29),
            (0x0b0e15, 0x2a2139),
            (0x424754, 0x495495),
            (0x8f9bb4, 0x848bbd),
            (0x8c909f, 0x848bbd),
            (0x747a8d, 0x848bbd),
            (0x62dcad, 0x72f1b8),
            (0xffb4a1, 0xfe4450),
            (0xf6c36b, 0xfede5d),
            (0xadc6ff, 0xff8b39),
            (0x9d7cd8, 0xff7edb),
            (0xf5a742, 0xff8b39),
            (0x7fd88f, 0x72f1b8),
            (0xfab283, 0x36f9f6),
            (0x56b6c2, 0xb084eb),
            (0xeeeeee, 0xffffff),
            (0x808080, 0x495495),
            (0x173327, 0x1a3a2a),
            (0x3d201a, 0x3a1a2a),
            (0x5d1805, 0x262335),
            (0xe5c07b, 0x36f9f6),
            (0xb35e64, 0xfe4450),
            (0xb48f4a, 0xfede5d),
            (0x4fa884, 0x72f1b8),
            (0x5d8ec2, 0xff8b39),
            (0x828bb8, 0xb084eb),
            (0xb8db87, 0x97f1d8),
            (0xe26a75, 0xff5e5b),
            (0xe06c75, 0xffffff),
        ],
    ),
    (
        "tokyonight",
        &[
            (0xe0e2ed, 0xc8d3f5),
            (0x10131b, 0x1a1b26),
            (0xc2c6d6, 0x828bb8),
            (0x181b23, 0x1a1b26),
            (0x1d2027, 0x1e2030),
            (0x0b0e15, 0x222436),
            (0x424754, 0x737aa2),
            (0x8f9bb4, 0x828bb8),
            (0x8c909f, 0x828bb8),
            (0x747a8d, 0x828bb8),
            (0x62dcad, 0xc3e88d),
            (0xffb4a1, 0xff757f),
            (0xf6c36b, 0xff966c),
            (0xadc6ff, 0x82aaff),
            (0x9d7cd8, 0xc099ff),
            (0xf5a742, 0xff966c),
            (0x7fd88f, 0xc3e88d),
            (0xfab283, 0x82aaff),
            (0x56b6c2, 0x86e1fc),
            (0xeeeeee, 0xc8d3f5),
            (0x808080, 0x828bb8),
            (0x5d1805, 0x1a1b26),
            (0xe5c07b, 0xffc777),
            (0xb35e64, 0xff757f),
            (0xb48f4a, 0xff966c),
            (0x4fa884, 0xc3e88d),
            (0x5d8ec2, 0x82aaff),
            (0xe06c75, 0xff757f),
        ],
    ),
    (
        "vercel",
        &[
            (0xe0e2ed, 0xededed),
            (0x10131b, 0x000000),
            (0xc2c6d6, 0x878787),
            (0x181b23, 0x000000),
            (0x1d2027, 0x1a1a1a),
            (0x0b0e15, 0x292929),
            (0x424754, 0x1f1f1f),
            (0x8f9bb4, 0x878787),
            (0x8c909f, 0x878787),
            (0x747a8d, 0x878787),
            (0x62dcad, 0x46a758),
            (0xffb4a1, 0xe5484d),
            (0xf6c36b, 0xffb224),
            (0xadc6ff, 0x52a8ff),
            (0x9d7cd8, 0xbf7af0),
            (0xf5a742, 0xf75590),
            (0x7fd88f, 0x63c46d),
            (0xfab283, 0xededed),
            (0x56b6c2, 0x0ac7ac),
            (0xeeeeee, 0xededed),
            (0x808080, 0x454545),
            (0x173327, 0x0f2613),
            (0x3d201a, 0x3c1618),
            (0x5d1805, 0x000000),
            (0xe5c07b, 0x0ac7ac),
            (0xb35e64, 0xe5484d),
            (0xb48f4a, 0xffb224),
            (0x4fa884, 0x46a758),
            (0x5d8ec2, 0x52a8ff),
            (0x828bb8, 0x878787),
            (0xb8db87, 0x63c46d),
            (0xe26a75, 0xff6166),
            (0xe06c75, 0x52a8ff),
        ],
    ),
    (
        "vesper",
        &[
            (0xe0e2ed, 0xffffff),
            (0x10131b, 0x101010),
            (0xc2c6d6, 0xa0a0a0),
            (0x181b23, 0x101010),
            (0x1d2027, 0x101010),
            (0x0b0e15, 0x101010),
            (0x424754, 0x282828),
            (0x8f9bb4, 0xa0a0a0),
            (0x8c909f, 0xa0a0a0),
            (0x747a8d, 0xa0a0a0),
            (0x62dcad, 0x99ffe4),
            (0xffb4a1, 0xff8080),
            (0xf6c36b, 0xffc799),
            (0xadc6ff, 0xffc799),
            (0x9d7cd8, 0xffc799),
            (0xf5a742, 0xffffff),
            (0x7fd88f, 0xa0a0a0),
            (0xfab283, 0xffffff),
            (0x56b6c2, 0xa0a0a0),
            (0xeeeeee, 0xffffff),
            (0x808080, 0x65737e),
            (0x173327, 0x0d2818),
            (0x3d201a, 0x281a1a),
            (0x5d1805, 0x101010),
            (0xe5c07b, 0xffc799),
            (0xb35e64, 0xff8080),
            (0xb48f4a, 0xffc799),
            (0x4fa884, 0x99ffe4),
            (0x5d8ec2, 0xffc799),
            (0x828bb8, 0xa0a0a0),
            (0xb8db87, 0x99ffe4),
            (0xe26a75, 0xff8080),
            (0xe06c75, 0xffffff),
        ],
    ),
    ("ycoding", &[]),
    (
        "zenburn",
        &[
            (0xe0e2ed, 0xdcdccc),
            (0x10131b, 0x3f3f3f),
            (0xc2c6d6, 0x9f9f9f),
            (0x181b23, 0x3f3f3f),
            (0x1d2027, 0x4f4f4f),
            (0x0b0e15, 0x5f5f5f),
            (0x424754, 0x5f5f5f),
            (0x8f9bb4, 0x9f9f9f),
            (0x8c909f, 0x9f9f9f),
            (0x747a8d, 0x9f9f9f),
            (0x62dcad, 0x7f9f7f),
            (0xffb4a1, 0xcc9393),
            (0xf6c36b, 0xf0dfaf),
            (0xadc6ff, 0xdfaf8f),
            (0x9d7cd8, 0xf0dfaf),
            (0xf5a742, 0xdfaf8f),
            (0x7fd88f, 0x7f9f7f),
            (0xfab283, 0x8cd0d3),
            (0x56b6c2, 0x93e0e3),
            (0xeeeeee, 0xdcdccc),
            (0x808080, 0x9f9f9f),
            (0x173327, 0x4f5f4f),
            (0x3d201a, 0x5f4f4f),
            (0x5d1805, 0x3f3f3f),
            (0xe5c07b, 0x93e0e3),
            (0xb35e64, 0xcc9393),
            (0xb48f4a, 0xf0dfaf),
            (0x4fa884, 0x7f9f7f),
            (0x5d8ec2, 0xdfaf8f),
            (0x828bb8, 0x93e0e3),
            (0xb8db87, 0x8fb28f),
            (0xe26a75, 0xdca3a3),
            (0xe06c75, 0xdcdccc),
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
            0x404040, 0x6d0091, 0x003f87, 0x8a0000, 0x004c06, 0x6b3200, 0x4c4000, 0x00484f,
            0x000000, 0x6d0091, 0x6b3200, 0x4c4000, 0x003f87, 0x404040, 0x004c06, 0x003f87,
            0x00484f, 0x000000, 0x404040,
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
            0x8a8a8a, 0xd68c27, 0x3b7dd8, 0xd1383d, 0x3d9a57, 0xd68c27, 0xb0851f, 0x318795,
            0x1a1a1a, 0xd68c27, 0xd68c27, 0xb0851f, 0x3b7dd8, 0xb0851f, 0x3d9a57, 0x3b7dd8,
            0x318795, 0x1a1a1a, 0x8a8a8a,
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
            0xb0b0b0, 0xe28aff, 0x69afff, 0xff8a8a, 0x00ff15, 0xff8f2e, 0xffd400, 0x00eaff,
            0xffffff, 0xe28aff, 0xff8f2e, 0xffd400, 0x69afff, 0xb0b0b0, 0x00ff15, 0x69afff,
            0x00eaff, 0xffffff, 0xb0b0b0,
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
            0x808080, 0x9d7cd8, 0xfab283, 0xe06c75, 0x7fd88f, 0xf5a742, 0xe5c07b, 0x56b6c2,
            0xeeeeee, 0x9d7cd8, 0xf5a742, 0xe5c07b, 0xfab283, 0xe5c07b, 0x7fd88f, 0xfab283,
            0x56b6c2, 0xeeeeee, 0x888888,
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
            ("desk", crate::chrome::BACKGROUND),
            ("chrome", crate::chrome::CHROME),
            ("sheet", crate::dialog::PANEL),
            ("prompt", crate::message::PROMPT),
            ("raised", crate::chrome::RAISED),
            ("recess", crate::chrome::BAND),
            ("hairline", crate::chrome::BORDER),
            ("shadow", crate::chrome::SHADOW),
            ("hairline-strong", crate::chrome::SEPARATOR),
            ("ink", crate::chrome::TEXT),
            ("ink-muted", crate::chrome::SUBDUED),
            ("ink-label", crate::chrome::LABEL),
            ("cobalt", crate::dialog::FOCUSED),
            ("active", crate::chrome::ACTIVE),
            ("on-cobalt", crate::dialog::FOCUSED_TEXT),
            ("terracotta", crate::chrome::ERROR),
            ("on-terracotta", crate::chrome::DESTRUCTIVE_TEXT),
            ("sage", crate::chrome::SUCCESS),
            ("amber", crate::chrome::WARNING),
            ("sage-soft", crate::message::ADDED_GUTTER),
            ("terracotta-soft", crate::message::REMOVED_GUTTER),
        ];
        for (name, dark) in roles {
            assert_eq!(token(&format!("{name}-dark")), dark, "{name}-dark");
            assert_eq!(token(name), daylight(dark), "{name}");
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
        for suffix in ["", "-dark"] {
            let get = |name: &str| token(&format!("{name}{suffix}"));
            for ink in ["ink", "ink-muted", "cobalt"] {
                assert!(contrast(get(ink), get("prompt")) >= 4.5);
            }
            for plane in ["desk", "sheet", "raised", "recess", "chrome"] {
                for ink in [
                    "ink",
                    "ink-muted",
                    "ink-label",
                    "cobalt",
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
            for (fill, ink) in [("cobalt", "on-cobalt"), ("terracotta", "on-terracotta")] {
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
        let raised = color(0x272a32);
        let sheet = color(0x1d2027);
        for (name, table) in THEMES.iter().chain(LIGHT_THEMES.iter()) {
            let pairs = palette_pairs(table);
            let find = |value: Color| {
                pairs
                    .iter()
                    .find(|(from, _)| *from == value)
                    .map_or(value, |(_, to)| *to)
            };
            if *name != DEFAULT {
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
            ("ycoding", 0x10131b, 0xfbf9f4),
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
            ("ycoding", 0x10131b, 0xe0e2ed, 0xfbf9f4, 0x1b1c19),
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
                        color(0x10131b),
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
