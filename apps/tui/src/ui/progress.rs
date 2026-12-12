use crate::{chrome, style::Color};
use std::io::{self, IsTerminal as _};
use unicode_width::{UnicodeWidthChar as _, UnicodeWidthStr as _};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Status {
    Active,
    Done,
    Failed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WidthClass {
    Standard,
    Compact,
    Narrow,
}

impl WidthClass {
    pub(crate) const STANDARD_MIN: usize = 60;
    pub(crate) const COMPACT_MIN: usize = 36;
    pub(crate) const MIN_COLUMNS: usize = 16;

    pub(crate) const fn from_columns(columns: usize) -> Self {
        if columns >= Self::STANDARD_MIN {
            Self::Standard
        } else if columns >= Self::COMPACT_MIN {
            Self::Compact
        } else {
            Self::Narrow
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct RenderOptions {
    pub width: usize,
    pub monochrome: bool,
}

impl RenderOptions {
    pub(crate) fn detect() -> Self {
        Self {
            width: terminal_columns().max(WidthClass::MIN_COLUMNS),
            monochrome: is_monochrome(),
        }
    }
}

pub(crate) struct ProgressBar<W: io::Write = io::Stderr> {
    writer: W,
    enabled: bool,
    options: RenderOptions,
    title: String,
    percent: u8,
    stage: String,
    drawn: bool,
}

impl ProgressBar<io::Stderr> {
    pub(crate) fn stderr(title: impl Into<String>) -> Self {
        let stderr = io::stderr();
        let enabled = stderr.is_terminal();
        Self::new(stderr, enabled, RenderOptions::detect(), title)
    }
}

impl<W: io::Write> ProgressBar<W> {
    pub(crate) fn new(
        writer: W,
        enabled: bool,
        options: RenderOptions,
        title: impl Into<String>,
    ) -> Self {
        Self {
            writer,
            enabled,
            options,
            title: title.into(),
            percent: 0,
            stage: String::new(),
            drawn: false,
        }
    }

    pub(crate) fn set_title(&mut self, title: impl Into<String>) {
        self.title = title.into();
    }

    pub(crate) fn update(&mut self, percent: u8, stage: impl Into<String>) {
        self.percent = percent.min(100);
        self.stage = stage.into();
        self.draw(Status::Active, false);
    }

    pub(crate) fn finish(&mut self, stage: impl Into<String>) {
        self.percent = 100;
        self.stage = stage.into();
        self.draw(Status::Done, true);
    }

    pub(crate) fn fail(&mut self, stage: impl Into<String>) {
        self.stage = stage.into();
        self.draw(Status::Failed, true);
    }

    pub(crate) fn clear(&mut self) {
        if !self.enabled || !self.drawn {
            return;
        }
        let _ = write!(self.writer, "\r\x1b[2K");
        let _ = self.writer.flush();
        self.drawn = false;
    }

    pub(crate) fn redraw(&mut self) {
        if !self.enabled || self.stage.is_empty() {
            return;
        }
        self.draw(Status::Active, false);
    }

    fn draw(&mut self, status: Status, newline: bool) {
        if !self.enabled {
            return;
        }
        let line = render_line(&self.title, self.percent, &self.stage, status, self.options);
        let _ = write!(self.writer, "\r\x1b[2K{line}");
        if newline {
            let _ = writeln!(self.writer);
            self.drawn = false;
        } else {
            self.drawn = true;
        }
        let _ = self.writer.flush();
    }
}

pub(crate) fn render_line(
    title: &str,
    percent: u8,
    stage: &str,
    status: Status,
    options: RenderOptions,
) -> String {
    let width = options.width.max(WidthClass::MIN_COLUMNS);
    let pct = percent.min(100);
    let glyph = match status {
        Status::Active => "●",
        Status::Done => "✓",
        Status::Failed => "✕",
    };
    let accent = match status {
        Status::Active => chrome::INFO,
        Status::Done => chrome::SUCCESS,
        Status::Failed => chrome::ERROR,
    };
    let pct_text = format!("{pct:>3}%");

    let mut out = String::with_capacity(width * 2);
    match WidthClass::from_columns(width) {
        WidthClass::Standard => {
            let bar_width = 20usize;
            let bar = format_bar(pct, bar_width, accent, options.monochrome);
            let title_text = truncate(title, 28);
            let used = 1 + 1 + title_text.width() + 2 + bar_width + 2 + 4;
            let remaining = width.saturating_sub(used);

            push_styled(&mut out, glyph, Some(accent), false, options.monochrome);
            out.push(' ');
            push_styled(
                &mut out,
                &title_text,
                Some(chrome::TEXT),
                true,
                options.monochrome,
            );
            out.push_str("  ");
            out.push_str(&bar);
            out.push_str("  ");
            push_styled(
                &mut out,
                &pct_text,
                Some(chrome::SUBDUED),
                false,
                options.monochrome,
            );
            if remaining >= 4 && !stage.is_empty() {
                out.push_str("  ");
                let label = truncate(stage, remaining - 2);
                push_styled(
                    &mut out,
                    &label,
                    Some(chrome::SUBDUED),
                    false,
                    options.monochrome,
                );
            }
        }
        WidthClass::Compact => {
            let bar_width = 12usize;
            let bar = format_bar(pct, bar_width, accent, options.monochrome);
            let used = 1 + 1 + bar_width + 2 + 4;
            let remaining = width.saturating_sub(used);

            push_styled(&mut out, glyph, Some(accent), false, options.monochrome);
            out.push(' ');
            out.push_str(&bar);
            out.push_str("  ");
            push_styled(
                &mut out,
                &pct_text,
                Some(chrome::SUBDUED),
                false,
                options.monochrome,
            );
            if remaining >= 3 && !stage.is_empty() {
                out.push(' ');
                let label = truncate(stage, remaining - 1);
                push_styled(
                    &mut out,
                    &label,
                    Some(chrome::SUBDUED),
                    false,
                    options.monochrome,
                );
            }
        }
        WidthClass::Narrow => {
            let used = 1 + 1 + 4;
            let remaining = width.saturating_sub(used);

            push_styled(&mut out, glyph, Some(accent), false, options.monochrome);
            out.push(' ');
            push_styled(
                &mut out,
                &pct_text,
                Some(chrome::SUBDUED),
                false,
                options.monochrome,
            );
            if remaining >= 3 && !stage.is_empty() {
                out.push(' ');
                let label = truncate(stage, remaining - 1);
                push_styled(
                    &mut out,
                    &label,
                    Some(chrome::SUBDUED),
                    false,
                    options.monochrome,
                );
            }
        }
    }
    out
}

fn format_bar(percent: u8, width: usize, fill_color: Color, monochrome: bool) -> String {
    let filled = ((usize::from(percent.min(100)) * width) + 50) / 100;
    let filled = filled.min(width);
    let empty = width - filled;
    let mut out = String::with_capacity(width * 4);
    if filled > 0 {
        let segment = "━".repeat(filled);
        push_styled(&mut out, &segment, Some(fill_color), false, monochrome);
    }
    if empty > 0 {
        let segment = "─".repeat(empty);
        push_styled(&mut out, &segment, Some(chrome::BORDER), false, monochrome);
    }
    out
}

fn push_styled(out: &mut String, text: &str, color: Option<Color>, bold: bool, monochrome: bool) {
    if monochrome {
        out.push_str(text);
        return;
    }
    let mut wrote = false;
    if bold {
        out.push_str("\x1b[1m");
        wrote = true;
    }
    if let Some(Color::Rgb { r, g, b }) = color {
        out.push_str(&format!("\x1b[38;2;{r};{g};{b}m"));
        wrote = true;
    }
    out.push_str(text);
    if wrote {
        out.push_str("\x1b[0m");
    }
}

fn truncate(text: &str, max_width: usize) -> String {
    if text.width() <= max_width {
        return text.to_owned();
    }
    if max_width == 0 {
        return String::new();
    }
    if max_width == 1 {
        return "…".into();
    }
    let mut out = String::new();
    let mut used = 0;
    for ch in text.chars() {
        let w = ch.width().unwrap_or(0);
        if used + w + 1 > max_width {
            break;
        }
        out.push(ch);
        used += w;
    }
    out.push('…');
    out
}

fn is_monochrome() -> bool {
    std::env::var_os("NO_COLOR").is_some_and(|v| !v.is_empty())
        || std::env::var_os("TERM").is_some_and(|v| v == "dumb")
}

#[cfg(unix)]
fn terminal_columns() -> usize {
    let mut winsize = libc::winsize {
        ws_row: 0,
        ws_col: 0,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    let ok = unsafe { libc::ioctl(libc::STDERR_FILENO, libc::TIOCGWINSZ, &mut winsize) } == 0;
    if ok && winsize.ws_col > 0 {
        return usize::from(winsize.ws_col);
    }
    std::env::var("COLUMNS")
        .ok()
        .and_then(|value| value.parse::<usize>().ok())
        .filter(|&cols| cols > 0)
        .unwrap_or(80)
}

#[cfg(not(unix))]
fn terminal_columns() -> usize {
    80
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strip_ansi(input: &str) -> String {
        let mut out = String::with_capacity(input.len());
        let mut chars = input.chars().peekable();
        while let Some(ch) = chars.next() {
            if ch == '\x1b' && chars.peek() == Some(&'[') {
                chars.next();
                for next in chars.by_ref() {
                    if ('@'..='~').contains(&next) {
                        break;
                    }
                }
            } else {
                out.push(ch);
            }
        }
        out
    }

    #[test]
    fn width_class_edges_adapt_bar_and_fields() {
        assert_eq!(WidthClass::from_columns(60), WidthClass::Standard);
        assert_eq!(WidthClass::from_columns(59), WidthClass::Compact);
        assert_eq!(WidthClass::from_columns(36), WidthClass::Compact);
        assert_eq!(WidthClass::from_columns(35), WidthClass::Narrow);

        let standard = render_line(
            "Updating ycoding 0.15.2",
            50,
            "Downloading release",
            Status::Active,
            RenderOptions {
                width: 80,
                monochrome: true,
            },
        );
        assert_eq!(
            standard,
            "● Updating ycoding 0.15.2  ━━━━━━━━━━──────────   50%  Downloading release"
        );
        assert!(standard.width() <= 80);

        let standard_edge = render_line(
            "Updating ycoding 0.15.2",
            50,
            "Downloading release",
            Status::Active,
            RenderOptions {
                width: 60,
                monochrome: true,
            },
        );
        assert!(standard_edge.contains("━━━━━━━━━━──────────"));
        assert!(standard_edge.width() <= 60);

        let compact = render_line(
            "Updating ycoding 0.15.2",
            50,
            "Downloading release",
            Status::Active,
            RenderOptions {
                width: 59,
                monochrome: true,
            },
        );
        assert!(!compact.contains("Updating ycoding"));
        assert!(compact.contains("━━━━━━──────"));
        assert!(compact.contains(" 50%"));
        assert!(compact.width() <= 59);

        let compact_edge = render_line(
            "Updating ycoding 0.15.2",
            50,
            "Downloading release",
            Status::Active,
            RenderOptions {
                width: 36,
                monochrome: true,
            },
        );
        assert!(compact_edge.contains("━━━━━━──────"));
        assert!(compact_edge.width() <= 36);

        let narrow = render_line(
            "Updating ycoding 0.15.2",
            50,
            "Downloading release",
            Status::Active,
            RenderOptions {
                width: 35,
                monochrome: true,
            },
        );
        assert!(!narrow.contains('━'));
        assert!(!narrow.contains('─'));
        assert!(narrow.starts_with("●  50% Downloading release"));
        assert!(narrow.width() <= 35);

        let min_narrow = render_line(
            "Updating ycoding 0.15.2",
            50,
            "Downloading release",
            Status::Active,
            RenderOptions {
                width: 16,
                monochrome: true,
            },
        );
        assert!(min_narrow.starts_with("●  50% "));
        assert!(min_narrow.ends_with('…'));
        assert!(min_narrow.width() <= 16);
    }

    #[test]
    fn monochrome_emits_no_escape_codes_and_truecolor_uses_design_tokens() {
        let mono = render_line(
            "Updating ycoding 0.15.2",
            65,
            "Verifying archive",
            Status::Active,
            RenderOptions {
                width: 80,
                monochrome: true,
            },
        );
        assert!(!mono.contains('\x1b'));

        let active = render_line(
            "Updating ycoding 0.15.2",
            65,
            "Verifying archive",
            Status::Active,
            RenderOptions {
                width: 80,
                monochrome: false,
            },
        );
        assert!(active.contains("\x1b[38;2;130;180;255m●\x1b[0m"));
        assert!(active.contains("\x1b[38;2;44;58;84m"));
        assert_eq!(strip_ansi(&active), mono);

        let done = render_line(
            "Updating ycoding 0.15.2",
            100,
            "Updated to 0.15.2",
            Status::Done,
            RenderOptions {
                width: 80,
                monochrome: false,
            },
        );
        assert!(done.contains("\x1b[38;2;110;224;168m✓\x1b[0m"));

        let failed = render_line(
            "Updating ycoding 0.15.2",
            30,
            "Download failed",
            Status::Failed,
            RenderOptions {
                width: 80,
                monochrome: false,
            },
        );
        assert!(failed.contains("\x1b[38;2;255;135;107m✕\x1b[0m"));
    }

    #[test]
    fn disabled_progress_bar_writes_nothing_and_enabled_clears_and_terminates() {
        let mut quiet = ProgressBar::new(
            Vec::<u8>::new(),
            false,
            RenderOptions {
                width: 80,
                monochrome: true,
            },
            "Updating ycoding 0.15.2",
        );
        quiet.update(30, "Downloading release");
        quiet.clear();
        quiet.finish("Updated to 0.15.2");
        assert!(quiet.writer.is_empty());

        let mut tty = ProgressBar::new(
            Vec::<u8>::new(),
            true,
            RenderOptions {
                width: 80,
                monochrome: true,
            },
            "Updating ycoding 0.15.2",
        );
        tty.update(30, "Downloading release");
        tty.clear();
        tty.finish("Updated to 0.15.2");
        let output = String::from_utf8(tty.writer).unwrap();
        assert!(output.contains("Downloading release"));
        assert!(output.contains("\r\x1b[2K"));
        assert!(output.ends_with("Updated to 0.15.2\n"));
    }
}
