use crate::{chrome, ink, intro, projects::Canvas, session::App, style::Color, theme, wires};

const MASKS: [[&[u8; 14]; 12]; 5] = [
    [
        b"   **    **   ",
        b"   **    **   ",
        b"    ******    ",
        b"  **********  ",
        b" ************ ",
        b" **........** ",
        b"***.oo..oo.***",
        b"***.oo..oo.***",
        b" **........** ",
        b"  **********  ",
        b"   **    **   ",
        b"  ***    ***  ",
    ],
    [
        b"      ++      ",
        b"      **      ",
        b"   ********   ",
        b"  **********  ",
        b" ***..**..*** ",
        b"***....*...***",
        b"***.oo..oo.***",
        b"***.oo..oo.***",
        b" **...**...** ",
        b"  ****..****  ",
        b"   ********   ",
        b"  **  **  **  ",
    ],
    [
        b"  **      **  ",
        b"  ***    ***  ",
        b"  **********  ",
        b" ************ ",
        b" ************ ",
        b" **........** ",
        b" **.oo..oo.** ",
        b" **.oo..oo.** ",
        b"  ***....***  ",
        b"   ********   ",
        b"   ***  ***   ",
        b"   **    **   ",
    ],
    [
        b"      **      ",
        b"     ****     ",
        b"    ******    ",
        b"   ********   ",
        b"  **********  ",
        b" ***......*** ",
        b"***.oo..oo.***",
        b"***.oo..oo.***",
        b" **........** ",
        b"  **********  ",
        b" ***  **  *** ",
        b" **   **   ** ",
    ],
    [
        b"**************",
        b"**************",
        b"*            *",
        b"*            *",
        b"*  *         *",
        b"*   *        *",
        b"*    *       *",
        b"*   *        *",
        b"*  *   ++++  *",
        b"*            *",
        b"*            *",
        b"**************",
    ],
];
const AVATARS: [u32; 6] = [0x79e5c3, 0xc6adff, 0x94cafe, 0xf7bf75, 0x73e3bd, 0xa2cafe];
const ROLES: [Color; 6] = [
    chrome::TOOL,
    chrome::NOTE,
    chrome::INFO,
    chrome::WARNING,
    chrome::SUCCESS,
    chrome::INFO,
];
const DOTS: [[u8; 4]; 2] = [[1, 2, 4, 64], [8, 16, 32, 128]];

fn braille(app: &App) -> bool {
    app.settings.braille_wires() && ink::depth() != ink::Depth::None
}

pub(crate) fn enabled(app: &App) -> bool {
    intro::animate(app) && app.settings.braille_wires()
}

fn sample(app: &App) -> Option<u64> {
    (app.settings.animations() && !app.transcript.still).then(|| app.landscape.team_elapsed(app))
}

#[derive(Clone, Copy)]
pub(crate) struct Sprite {
    face: usize,
    offset: u64,
    running: bool,
}

impl Sprite {
    pub(crate) fn new(key: &str, shell: bool, running: bool) -> Self {
        let seed = wires::seed(key);
        let face = if shell {
            4 + seed as usize % 2
        } else {
            seed as usize % 4
        };
        Self {
            face,
            offset: seed & 0xffff,
            running,
        }
    }

    pub(crate) fn ink(self, app: &App) -> Color {
        let dark = crate::history::theme(app) == theme::DEFAULT && !ink::light(app);
        let color = if dark {
            let rgb = AVATARS[self.face];
            Color::Rgb {
                r: (rgb >> 16) as u8,
                g: (rgb >> 8) as u8,
                b: rgb as u8,
            }
        } else {
            ROLES[self.face]
        };
        if self.running {
            return color;
        }
        let resolved = |value| {
            if dark {
                value
            } else {
                theme::resolve(app, value)
            }
        };
        let (
            Color::Rgb { r, g, b },
            Color::Rgb {
                r: red,
                g: green,
                b: blue,
            },
        ) = (resolved(color), resolved(chrome::CHROME))
        else {
            return color;
        };
        let fade = |fg: u8, bg: u8| ((78 * u16::from(fg) + 22 * u16::from(bg) + 50) / 100) as u8;
        Color::Rgb {
            r: fade(r, red),
            g: fade(g, green),
            b: fade(b, blue),
        }
    }

    fn pixels(self, time: Option<u64>) -> [u16; 12] {
        let shell = self.face >= 4;
        let time = time.filter(|_| self.running);
        let lagged = time.map(|ms| ms.wrapping_add(self.offset * 730));
        let blink = lagged.is_some_and(|t| (4200..4350).contains(&(t % 5000)));
        let scan = lagged.is_some_and(|t| (2312..3264).contains(&(t % 3400)));
        let step = !shell && lagged.is_some_and(|t| t % 1800 >= 864);
        let dim = if shell {
            time.is_some_and(|t| t % 1200 >= 600)
        } else {
            lagged.is_some_and(|t| t % 2200 >= 1100)
        };
        let first_glint = if shell { 7 } else { 6 };
        let mut pixels = [0; 12];
        for (y, row) in MASKS[self.face.min(4)].iter().enumerate() {
            for (x, &pixel) in row.iter().enumerate() {
                match pixel {
                    b'*' => pixels[y - usize::from(step && y >= 10)] |= 1 << x,
                    b'o' if !blink => pixels[y] |= 1 << (x + usize::from(scan)),
                    b'+' if !dim || x == first_glint => pixels[y] |= 1 << x,
                    _ => {}
                }
            }
        }
        pixels
    }

    pub(crate) fn rows(self, app: &App) -> [String; 2] {
        if !braille(app) {
            let plain = match self.face {
                0 => ["/oo\\", "L__J"],
                1 => ["-++-", "[oo]"],
                2 => ["^oo^", "\\__/"],
                3 => [" /\\ ", "(oo)"],
                _ => ["+--+", "|>_|"],
            };
            return plain.map(String::from);
        }
        let pixels = self.pixels(sample(app));
        std::array::from_fn(|y| {
            (0..4)
                .map(|x| self.cell(&pixels, x, y, true, false).unwrap_or(' '))
                .collect()
        })
    }

    fn cell(
        self,
        pixels: &[u16; 12],
        x: usize,
        y: usize,
        small: bool,
        portrait: bool,
    ) -> Option<char> {
        let shell = self.face >= 4;
        let mut bits = 0;
        let mut covered = false;
        for (dx, column) in DOTS.iter().enumerate() {
            for (dy, &dot) in column.iter().enumerate() {
                let (i, j) = (x * 2 + dx, y * 4 + dy);
                let (i, j) = if !small {
                    (i, j)
                } else if shell {
                    ([0, 1, 3, 5, 7, 9, 11, 13][i], [0, 2, 4, 6, 8, 9, 10, 11][j])
                } else {
                    ([0, 2, 4, 6, 7, 9, 11, 13][i], [0, 2, 4, 5, 6, 8, 9, 11][j])
                };
                if portrait
                    && !shell
                    && !match j {
                        0 => (5..9).contains(&i),
                        1..=3 | 9..=10 => (2..12).contains(&i),
                        11 => (3..10).contains(&i),
                        _ => true,
                    }
                {
                    continue;
                }
                covered = true;
                if pixels[j] & (1 << i) != 0 {
                    bits |= dot;
                }
            }
        }
        covered.then(|| if bits == 0 { ' ' } else { wires::braille(bits) })
    }

    pub(crate) fn portrait(
        self,
        app: &App,
        paper: &mut Canvas,
        (x, y, width, height): (usize, usize, usize, usize),
    ) {
        let width = width.min(paper.width().saturating_sub(x));
        if width == 0 || height == 0 {
            return;
        }
        let small = width < 9 || height < 5;
        let (cols, rows) = if small { (4, 2) } else { (7, 3) };
        let left = ((width * 12 + 50) / 100).min(width.saturating_sub(cols));
        let top = height.saturating_sub(rows + (height * 18 + 50) / 100);
        let time = sample(app).filter(|_| self.running);
        let ink = self.ink(app);
        let end = x + width;
        if !braille(app) {
            let blank = " ".repeat(width);
            let plain = self.rows(app);
            for row in 0..height {
                paper.band(x, y + row, width, chrome::CHROME);
                paper.text(x, y + row, end, &blank, chrome::TEXT, false);
                if (top..top + 2).contains(&row) {
                    paper.text(x + left, y + row, end, &plain[row - top], ink, false);
                }
            }
            return;
        }
        let sky = intro::portrait_sky(app, width, height, time.unwrap_or_default());
        let pixels = self.pixels(time);
        for row in 0..height {
            paper.band(x, y + row, width, chrome::CHROME);
            for col in 0..width {
                let sprite = (left..left + cols).contains(&col) && (top..top + rows).contains(&row);
                let (glyph, color) = if sprite
                    && let Some(symbol) = self.cell(&pixels, col - left, row - top, small, true)
                {
                    (symbol, ink)
                } else {
                    sky.dot(col, row)
                };
                paper.text(
                    x + col,
                    y + row,
                    end,
                    glyph.encode_utf8(&mut [0; 4]),
                    color,
                    false,
                );
            }
        }
    }

    pub(crate) fn signal(self, app: &App) -> String {
        if self.running {
            bars(app, self.offset * 220)
        } else {
            "  ".into()
        }
    }
}

pub(crate) fn signal(app: &App) -> String {
    bars(app, 0)
}

fn wave(ms: u64) -> u64 {
    let phase = ms % 1140;
    let (start, end, from, to) = match phase {
        0..342 => (0, 342, 60, 118),
        342..741 => (342, 741, 118, 38),
        741..969 => (741, 969, 38, 100),
        _ => (969, 1140, 100, 60),
    };
    let step = (phase - start) * 4 / (end - start);
    (4 - step) * from + step * to
}

fn bars(app: &App, offset: u64) -> String {
    if !braille(app) {
        return "||".into();
    }
    let time = sample(app);
    let mut cells = [0; 2];
    for (index, (height, delay)) in [(45, 0), (88, 600), (67, 340), (38, 840)]
        .into_iter()
        .enumerate()
    {
        let scale = time.map_or(400, |ms| wave(ms % 1140 + offset + delay));
        let count = ((height * scale + 5000) / 10000).clamp(1, 4) as usize;
        let first = (4 - count) / 2;
        for dot in &DOTS[index % 2][first..first + count] {
            cells[index / 2] |= dot;
        }
    }
    cells.into_iter().map(wires::braille).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{palette::Command, terminal, testing};
    use serde_json::json;

    fn app() -> App {
        let mut app = crate::browse::sample();
        app.transcript.still = false;
        app.system_light = false;
        app.presentation_time = Some(0);
        app
    }

    #[test]
    fn keyed_faces_and_terminal_keep_their_shape_and_palette_when_reordered() {
        let app = app();
        for (key, shell, rows, rgb) in [
            ("b", true, ["⡏⢍⠉⢹", "⣇⣁⣉⣸"], (162, 202, 254)),
            ("d", false, ["⢠⠾⠷⡄", "⢹⢥⡬⡏"], (247, 191, 117)),
            ("a", false, ["⢠⠷⠾⡄", "⢹⡥⢬⡏"], (121, 229, 195)),
            ("c", false, ["⢸⠶⠶⡇", "⠘⡧⢼⠃"], (148, 202, 254)),
            ("a", true, ["⡏⢍⠉⢹", "⣇⣁⣉⣸"], (115, 227, 189)),
            ("b", false, ["⣠⠺⡗⣄", "⢹⢕⡪⡏"], (198, 173, 255)),
        ] {
            let resting = Sprite::new(key, shell, false);
            assert_eq!(resting.rows(&app), rows);
            assert_eq!(resting.signal(&app), "  ");
            let (r, g, b) = rgb;
            let running = Sprite::new(key, shell, true);
            assert_eq!(running.ink(&app), Color::Rgb { r, g, b });
            assert_ne!(resting.ink(&app), running.ink(&app));
            assert!(
                running
                    .rows(&app)
                    .iter()
                    .all(|line| terminal::cell_width(line) == 4)
            );
            assert_eq!(terminal::cell_width(&running.signal(&app)), 2);
        }
        let sprite = Sprite::new("a", false, true);
        let sibling = Sprite::new("echo", false, true);
        assert_eq!(sprite.face, sibling.face);
        assert_ne!(sprite.rows(&app), sibling.rows(&app));
        assert_eq!(sprite.rows(&app), Sprite::new("a", false, true).rows(&app));
        assert_eq!(
            Sprite::new("a", false, false).ink(&app),
            Color::Rgb {
                r: 98,
                g: 183,
                b: 158
            }
        );
    }

    #[test]
    fn stepped_movement_changes_only_the_reference_parts_at_each_boundary() {
        let antenna = Sprite {
            face: 1,
            offset: 0,
            running: true,
        };
        for (row, before, after, from, until, period) in [
            (6, 0x3b37, 0x3807, 4200, 4350, 5000),
            (7, 0x3b37, 0x3e67, 2312, 3264, 3400),
            (11, 0x0ccc, 0, 864, 1800, 1800),
            (0, 0xc0, 0x40, 1100, 2200, 2200),
        ] {
            for (t, expected) in [
                (from - 1, before),
                (from, after),
                (until - 1, after),
                (until, before),
                (from + period, after),
            ] {
                let pixels = antenna.pixels(Some(t));
                assert_eq!(pixels[row], expected, "row {row} at {t}");
                assert_eq!(pixels[3], 0xffc);
            }
        }
        for key in ["a", "b"] {
            let shell = Sprite::new(key, true, true);
            for (t, cursor) in [
                (0, 0x2789),
                (599, 0x2789),
                (600, 0x2089),
                (1199, 0x2089),
                (1200, 0x2789),
            ] {
                let pixels = shell.pixels(Some(t));
                assert_eq!(
                    [
                        pixels[4], pixels[5], pixels[6], pixels[7], pixels[8], pixels[11]
                    ],
                    [0x2009, 0x2011, 0x2021, 0x2011, cursor, 0x3fff]
                );
            }
        }
    }

    #[test]
    fn working_follows_four_stepped_bars_without_resetting_at_the_sky_loop() {
        for (ms, value) in [
            (0, 240),
            (85, 240),
            (86, 298),
            (341, 414),
            (342, 472),
            (441, 472),
            (442, 392),
            (740, 232),
            (741, 152),
            (968, 338),
            (969, 400),
            (1139, 280),
        ] {
            assert_eq!(wave(ms), value, "wave at {ms}");
            assert_eq!(wave(ms + 1140), value, "repeat at {ms}");
        }
        let mut app = app();
        assert_eq!(app.landscape.team_tick(&app, true), Some(100));
        for (ms, expected) in [
            (0, "⠺⠗"),
            (99, "⠺⠗"),
            (100, "⠲⠗"),
            (200, "⠶⠗"),
            (300, "⠶⠖"),
            (400, "⢾⠖"),
            (500, "⠶⠒"),
            (600, "⠲⠶"),
            (700, "⠺⠶"),
            (800, "⢺⠖"),
            (900, "⢺⠖"),
            (1000, "⠾⠖"),
            (1100, "⠺⠗"),
            (12000, "⠲⠶"),
        ] {
            app.presentation_time = Some(ms);
            assert_eq!(signal(&app), expected, "Working at {ms}");
            assert_eq!(app.landscape.team_tick(&app, true), Some(100 - ms % 100));
        }
    }

    #[test]
    fn paused_invisible_and_disconnected_time_does_not_advance_a_sprite() {
        let mut app = app();
        let active = Sprite::new("a", false, true);
        let sleeping = Sprite::new("a", false, false);
        let rest = sleeping.rows(&app);
        assert_eq!(app.landscape.team_tick(&app, true), Some(100));
        app.presentation_time = Some(425);
        let held = (active.rows(&app), signal(&app));
        assert!(app.change_landscape(Command::LandscapeMotion));
        assert_eq!(app.landscape.team_tick(&app, true), None);
        app.presentation_time = Some(5_125);
        assert_eq!((active.rows(&app), signal(&app)), held);
        assert!(app.change_landscape(Command::LandscapeMotion));
        assert_eq!(app.landscape.team_tick(&app, true), Some(75));
        app.presentation_time = Some(5_200);
        assert_eq!(signal(&app), "⠶⠒");
        assert_eq!(app.landscape.team_tick(&app, false), None);
        app.presentation_time = Some(49_225);
        assert_eq!(signal(&app), "⠶⠒");
        assert_eq!(app.landscape.team_tick(&app, true), Some(100));
        app.online = false;
        assert_eq!(app.landscape.team_tick(&app, true), None);
        app.presentation_time = Some(60_000);
        assert_eq!(signal(&app), "⠶⠒");
        assert_eq!(sleeping.rows(&app), rest);
    }

    #[test]
    fn portrait_is_clipped_to_its_panel_and_updates_only_for_running_work() {
        let mut app = app();
        let portrait = |app: &App, running| {
            let mut paper = Canvas::filled((30, 9), chrome::SHEET);
            for y in 0..9 {
                paper.text(0, y, 30, &"!".repeat(30), chrome::ERROR, true);
            }
            Sprite::new("echo", false, running).portrait(app, &mut paper, (2, 1, 26, 7));
            let mut frame = paper.frame(None);
            if ink::light(app) {
                theme::apply_light(&mut frame, theme::DEFAULT);
            }
            testing::grid(&frame)
        };
        assert_eq!(app.landscape.team_tick(&app, true), Some(100));
        let initial = portrait(&app, true);
        let settled = portrait(&app, false);
        for y in 0..9 {
            for (x, cell) in initial.row(y).iter().enumerate() {
                let inside = (2..28).contains(&x) && (1..8).contains(&y);
                assert_eq!(cell.symbol() != "!", inside);
                assert_eq!(cell.bold, !inside);
                assert_eq!(
                    cell.bg,
                    testing::rgb(if inside {
                        chrome::CHROME
                    } else {
                        chrome::SHEET
                    })
                );
            }
        }
        let rows = initial.rows();
        for (index, expected) in ["⣐⣦⣤⣴⣂", "⣼⡏⣭⠉⣭⢹⣧", "⠈⢳⡖⠒⢲⠞⠁"].into_iter().enumerate()
        {
            assert!(rows[4 + index].contains(expected), "{}", rows[4 + index]);
        }
        assert_eq!(initial.row(1)[14].symbol(), "⠄");
        app.presentation_time = Some(100);
        assert_eq!(portrait(&app, true).row(1)[14].symbol(), " ");
        let still = portrait(&app, false);
        for y in 0..settled.height {
            assert_eq!(still.row(y), settled.row(y));
        }
        app.system_light = true;
        let light = portrait(&app, true);
        assert_eq!(
            light.row(5)[5].bg,
            testing::rgb(theme::daylight(chrome::CHROME))
        );
        assert_eq!(
            light.row(5)[5].fg,
            testing::rgb(theme::daylight(chrome::TOOL))
        );
    }

    #[test]
    fn reduced_motion_and_non_braille_render_fixed_width_rows_without_a_deadline() {
        let mut app = app();
        let sprite = Sprite::new("a", true, true);
        app.settings.update(&["animations"], json!(false)).unwrap();
        assert_eq!(signal(&app), "⢾⠷");
        assert_eq!(app.landscape.team_tick(&app, true), None);
        assert_eq!(sprite.rows(&app), ["⡏⢍⠉⢹", "⣇⣁⣉⣸"]);
        app.settings.update(&["animations"], json!(true)).unwrap();
        app.settings
            .update(&["terminal", "braille"], json!(false))
            .unwrap();
        assert_eq!(app.landscape.team_tick(&app, true), None);
        assert_eq!(signal(&app), "||");
        assert_eq!(sprite.rows(&app), ["+--+", "|>_|"]);
        let mut paper = Canvas::new((12, 4));
        sprite.portrait(&app, &mut paper, (1, 0, 10, 4));
        let frame = paper.frame(None);
        assert!(frame.lines.iter().all(|line| line.images.is_empty()));
        let rows = testing::grid(&frame).rows();
        assert!(rows.iter().all(|line| line.is_ascii() && line.len() == 12));
        assert!(rows.join("\n").contains("|>_|"));
    }
}
