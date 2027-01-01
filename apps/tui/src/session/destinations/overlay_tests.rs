use super::{Action, App, Detail, Inspection, Key, Location, Modal, atelier};
use crate::{
    chrome::{INFO, SELECTED, SHEET, TEXT},
    dialog,
    launch::{self, Selection},
    projects::Canvas,
    settings::Settings,
    terminal::{self, Frame, cell_width},
    ui, view,
};
use serde_json::json;

type Size = (usize, usize);
type Rect = (usize, usize, usize, usize);
const SMALL: Size = (80, 24);
const WIDE: Size = (168, 48);
const DRAFT: &str = "keep ก้ 界 🪷";

fn page(title: &str) -> App {
    let mut app = App::new(
        Location {
            directory: std::env::temp_dir()
                .join(launch::random_hex().unwrap())
                .to_string_lossy()
                .into_owned(),
            workspace_id: None,
        },
        Selection::Home,
    );
    app.apply_settings(Settings::with(
        json!({"theme":{"mode":"dark"},"animations":false}),
    ));
    app.draft.insert(DRAFT);
    app.draft.select_horizontal(false);
    for key in [
        Key::Function(2, false),
        Key::Paste(title.into()),
        Key::Enter,
    ] {
        local(&mut app, key, SMALL);
    }
    assert_eq!(detail(&mut app).title(), title);
    app
}

fn detail(app: &mut App) -> &mut Detail {
    let Modal::Tool(page) = &mut app.modal else {
        panic!("lost destination")
    };
    page.detail.as_deref_mut().unwrap()
}

#[track_caller]
fn local(app: &mut App, key: Key, size: Size) {
    assert!(
        matches!(app.edit(key.clone(), size), Action::None),
        "{key:?} dispatched an action"
    );
    assert!(app.id.is_none());
    assert_eq!(app.draft.text(), DRAFT);
    assert_eq!(app.draft.selected_columns(0, 80, 1), Some(10..12));
    assert_eq!(app.draft.cursor(), "keep ก้ 界 ".len());
    assert!(!app.voice.output_busy());
    assert!(!crate::interaction::take_listen(app));
    assert_eq!(crate::interaction::take_browse(app), None);
}

fn click(app: &mut App, (col, row): Size, size: Size) {
    local(app, Key::MouseDown { col, row }, size);
    local(app, Key::Click { col, row }, size);
}

#[track_caller]
fn position(frame: &Frame, label: &str) -> Size {
    frame
        .lines
        .iter()
        .enumerate()
        .find_map(|(row, line)| {
            line.text
                .find(label)
                .map(|at| (cell_width(&line.text[..at]), row))
        })
        .unwrap_or_else(|| panic!("missing {label} at {}×{}", frame.width, frame.lines.len()))
}

#[track_caller]
fn at(frame: &Frame, col: usize, row: usize, label: &str) {
    let cells = terminal::cells(&frame.lines[row], frame.width);
    let text = cells[col..col + cell_width(label)]
        .iter()
        .map(|(_, s)| s.as_str())
        .collect::<String>();
    assert_eq!(text, label, "at ({col},{row})");
}

fn incremental(before: &Frame, after: &Frame) -> vt100::Parser {
    let previous = ui::render(before);
    let next = ui::render(after);
    let mut terminal = vt100::Parser::new(previous.height() as u16, previous.width() as u16, 0);
    terminal.process(&ui::diff(None, &previous));
    let diff = ui::diff(Some(&previous), &next);
    assert!(!diff.windows(4).any(|seq| seq == b"\x1b[2J"));
    terminal.process(&diff);
    let mut fresh = vt100::Parser::new(next.height() as u16, next.width() as u16, 0);
    fresh.process(&ui::diff(None, &next));
    for y in 0..next.height() as u16 {
        for x in 0..next.width() as u16 {
            assert_eq!(
                terminal.screen().cell(y, x),
                fresh.screen().cell(y, x),
                "incremental ({x},{y})"
            );
        }
    }
    terminal
}

#[track_caller]
fn opaque((left, top, width, height): Rect, a: (&Frame, &Frame), b: (&Frame, &Frame)) {
    let (first, second) = (ui::render(a.1), ui::render(b.1));
    let (one, two) = (incremental(a.0, a.1), incremental(b.0, b.1));
    let mut distinct = false;
    for y in top..top + height {
        let prior = terminal::cells(&a.0.lines[y], a.0.width);
        let other = terminal::cells(&b.0.lines[y], b.0.width);
        let actual = terminal::cells(&a.1.lines[y], a.1.width);
        let against = terminal::cells(&b.1.lines[y], b.1.width);
        for x in left..left + width {
            distinct |= prior[x].1 != other[x].1;
            assert_eq!(actual[x], against[x], "frame ({x},{y})");
            let cell = first.cell(x, y).unwrap();
            assert_eq!(cell, second.cell(x, y).unwrap(), "iocraft ({x},{y})");
            assert!(cell.hyperlink.is_none());
            assert_eq!(
                cell.background_color,
                Some(ui::color(SHEET)),
                "sheet ({x},{y})"
            );
            assert_eq!(
                one.screen().cell(y as u16, x as u16),
                two.screen().cell(y as u16, x as u16),
                "terminal ({x},{y})"
            );
        }
    }
    assert!(
        distinct,
        "the two parents must differ underneath this sheet"
    );
    assert_eq!((a.1.cursor, b.1.cursor), (None, None));
}

#[track_caller]
fn restored(app: &App, before: &Frame, open: &Frame) {
    let after = view::frame(app, (before.width, before.lines.len()));
    assert_eq!(after.cursor, before.cursor);
    for (y, (old, new)) in before.lines.iter().zip(&after.lines).enumerate() {
        assert_eq!(
            terminal::cells(old, before.width),
            terminal::cells(new, after.width),
            "restored row {y}"
        );
    }
    incremental(open, &after);
}

#[test]
fn installed_version_erases_i_and_restores_selection() {
    let mut app = page("Update YCoding");
    let updates = app.updates.label();
    let mut other = page("Settings");
    let parent = view::frame(&other, SMALL);
    detail(&mut other).inspect = Some(Inspection::Detail(format!(
        "Installed version\n\n{}",
        launch::VERSION
    )));
    let comparison = view::frame(&other, SMALL);
    assert_eq!(atelier::page_geometry(SMALL), (2, 4, 76, 16));
    for pointer in [false, true] {
        let before = view::frame(&app, SMALL);
        at(&before, 2, 8, "▌ Installed version");
        if pointer {
            click(&mut app, (4, 8), SMALL);
        } else {
            local(&mut app, Key::Enter, SMALL);
        }
        let open = view::frame(&app, SMALL);
        at(&open, 5, 8, "DETAIL");
        at(&open, 5, 10, "Installed version");
        at(&open, 5, 12, launch::VERSION);
        assert_eq!(
            terminal::cells(&open.lines[8], 80)[4],
            (dialog::style(TEXT, SHEET, false), " ".into()),
            "covered I"
        );
        opaque((2, 7, 76, 9), (&before, &open), (&parent, &comparison));
        local(&mut app, Key::Escape, SMALL);
        restored(&app, &before, &open);
        assert_eq!(app.updates.label(), updates);
    }
}

#[test]
fn confirm_erases_d_and_restores_decision() {
    let mut app = page("Overlays & sheets");
    let mut other = page("Inputs & selectors");
    let parent = view::frame(&other, SMALL);
    detail(&mut other).sample.overlay =
        Some("Confirm\n\nDelete permanently?\n\n▌ Cancel       Delete".into());
    let comparison = view::frame(&other, SMALL);
    for _ in 0..2 {
        local(&mut app, Key::Down, SMALL);
    }
    let before = view::frame(&app, SMALL);
    at(&before, 4, 9, "Decision");
    at(&before, 4, 11, "Confirm");
    click(&mut app, (4, 11), SMALL);
    let open = view::frame(&app, SMALL);
    at(&open, 5, 7, "COMPONENT EXAMPLE");
    at(&open, 5, 9, "Confirm");
    at(&open, 5, 11, "Delete permanently?");
    at(&open, 5, 13, "▌ Cancel");
    assert_eq!(
        terminal::cells(&open.lines[9], 80)[4],
        (dialog::style(TEXT, SHEET, false), " ".into()),
        "covered D"
    );
    opaque((2, 6, 76, 11), (&before, &open), (&parent, &comparison));
    local(&mut app, Key::Escape, SMALL);
    restored(&app, &before, &open);
    at(&view::frame(&app, SMALL), 4, 9, "Decision");
}

fn voice(index: usize, title: &str) {
    let mut a = page("Voice & audio");
    let mut b = page("Voice & audio");
    let mut alternate = b.voice.preferences().clone();
    alternate.locale = alternate.locale.cycle();
    b.voice.set_preferences(alternate);
    for app in [&mut a, &mut b] {
        for _ in 0..index {
            local(app, Key::Down, SMALL);
        }
    }
    let preferences = [a.voice.preferences().clone(), b.voice.preferences().clone()];
    let settings = a.settings.snapshot();
    for size in [SMALL, WIDE] {
        let before = view::frame(&a, size);
        let parent = view::frame(&b, size);
        for label in ["Persona", "Input", "Output", "Language", "Voice preview"] {
            position(&before, label);
        }
        let label = if index == 1 { "Input" } else { "Output" };
        let (marker, row) = position(&parent, &format!("▌ {label}"));
        let target = (marker + 2, row);
        at(&parent, target.0, target.1, label);
        assert!(atelier::at(&b.page_spots.borrow(), row, target.0).is_some());
        local(&mut a, Key::Enter, size);
        click(&mut b, target, size);
        let open = view::frame(&a, size);
        let comparison = view::frame(&b, size);
        let (x, y, w, h) = atelier::page_geometry(size);
        let left = x + (w - 76) / 2;
        let mut sheet = (y..y + h).filter(|&row| {
            terminal::cells(&open.lines[row], size.0)[left]
                .0
                .background_color
                == Some(SHEET)
        });
        let top = sheet.next().expect("no voice sheet");
        let bottom = sheet.next_back().expect("missing voice controls");
        for frame in [&open, &comparison] {
            at(frame, left + 3, top + 1, title);
            at(frame, left + 70, top + 1, "Esc");
            at(frame, left + 3, bottom, "Settings / Voice & audio");
            at(frame, left + 69, bottom, "Done");
        }
        opaque(
            (left, top, 76, bottom - top + 1),
            (&before, &open),
            (&parent, &comparison),
        );
        let text = open.lines[top..=bottom]
            .iter()
            .map(|line| {
                terminal::cells(line, size.0)[left..left + 76]
                    .iter()
                    .map(|(_, glyph)| glyph.as_str())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains(title), "missing {title}");
        assert!(text.contains("Esc") && text.contains("Done"));
        if index == 1 {
            assert!(text.contains("System default"));
            assert!(text.contains("Voice chat") && text.to_lowercase().contains("off"));
            assert!(text.contains("sound settings"));
        } else {
            assert!(text.contains(a.voice.output.as_deref().unwrap_or("System default")));
            assert!(text.contains("Playback"));
        }
        assert!(!text.contains("Voice preview"));
        click(&mut a, position(&open, "Done"), size);
        local(&mut b, Key::Escape, size);
        restored(&a, &before, &open);
        restored(&b, &parent, &comparison);
        for (app, expected) in [(&a, &preferences[0]), (&b, &preferences[1])] {
            assert_eq!(app.voice.preferences(), expected);
            assert_eq!(app.settings.snapshot(), settings);
            assert!(!crate::controls::capture_defaults(app).1);
        }
    }
}

#[test]
fn voice_input_is_opaque_and_read_only() {
    voice(1, "Microphone input");
}

#[test]
fn voice_output_is_opaque_and_read_only() {
    voice(2, "Output");
}

#[test]
fn component_examples_replace_every_cell() {
    let mut app = page("Overlays & sheets");
    let saved = app.settings.snapshot();
    for (index, (name, body)) in [
        ("Command search", "/  Find an action"),
        ("Decision", "Allow this edit?"),
        ("Confirm", "Delete permanently?"),
        ("Form", "Select test target"),
        ("Context", "Token use"),
        ("Image", "◇  Text fallback"),
    ]
    .into_iter()
    .enumerate()
    {
        if index > 0 {
            local(&mut app, Key::Down, SMALL);
        }
        let before = view::frame(&app, SMALL);
        at(&before, 4, 7 + 2 * index, name);
        local(&mut app, Key::Enter, SMALL);
        let open = view::frame(&app, SMALL);
        let (x, y) = position(&open, "COMPONENT EXAMPLE");
        at(&open, x, y + 2, name);
        at(&open, x, y + 4, body);
        let (_, bottom) = position(&open, "Esc  Close");
        for (row, line) in open.lines.iter().enumerate().take(bottom + 1).skip(y - 1) {
            let cells = terminal::cells(line, 80);
            for col in [2, 3, 4, 75, 76, 77] {
                assert_eq!(
                    cells[col],
                    (dialog::style(TEXT, SHEET, false), " ".into()),
                    "{name} padding ({col},{row})"
                );
            }
        }
        local(&mut app, Key::Escape, SMALL);
        restored(&app, &before, &open);
        assert_eq!(app.settings.snapshot(), saved);
    }
}

#[test]
fn wide_edges_repair_only_split_graphemes() {
    let size = (148, 24);
    let prepare = |text: String| {
        let mut app = page("Inputs & selectors");
        for key in [
            Key::Down,
            Key::Enter,
            Key::Paste(text),
            Key::Enter,
            Key::End,
        ] {
            local(&mut app, key, size);
        }
        app
    };
    let mut a = prepare(format!("a界{}🪷z", "b".repeat(74)));
    let mut b = prepare(format!("a{}z", "x".repeat(78)));
    let before = view::frame(&a, size);
    let parent = view::frame(&b, size);
    at(&before, 34, 8, "a界");
    at(&before, 111, 8, "🪷z");
    at(&before, 6, 13, "Validation");
    local(&mut a, Key::Enter, size);
    click(&mut b, (6, 13), size);
    let open = view::frame(&a, size);
    let comparison = view::frame(&b, size);
    at(&open, 39, 10, "!  Enter a folder");
    at(&open, 34, 8, "a  ");
    at(&open, 111, 8, "  z");
    opaque((36, 7, 76, 9), (&before, &open), (&parent, &comparison));
    local(&mut a, Key::Escape, size);
    restored(&a, &before, &open);
}

#[test]
fn inspect_text_replaces_both_backgrounds_and_restores() {
    let mut app = page("Settings");
    let mut other = page("Inputs & selectors");
    let before = view::frame(&app, SMALL);
    let parent = view::frame(&other, SMALL);
    let text = "inspect ก้ 界 🪷\n".repeat(18);
    detail(&mut app).inspect = Some(Inspection::Detail(text.clone()));
    detail(&mut other).inspect = Some(Inspection::Detail(text));
    let open = view::frame(&app, SMALL);
    let comparison = view::frame(&other, SMALL);
    at(&open, 5, 7, "inspect ก้ 界 🪷");
    at(&open, 5, 19, "Esc  Close");
    opaque((2, 4, 76, 16), (&before, &open), (&parent, &comparison));
    detail(&mut app).inspect = Some(Inspection::Detail("short ก้ 界 🪷".into()));
    let short = view::frame(&app, SMALL);
    at(&short, 5, 10, "short ก้ 界 🪷");
    assert!(
        !short
            .lines
            .iter()
            .any(|line| line.text.contains("inspect ก้"))
    );
    incremental(&open, &short);
    local(&mut app, Key::Escape, SMALL);
    restored(&app, &before, &short);
}

#[test]
fn inspect_text_wraps_scrolls_and_restores() {
    let mut app = page("Settings");
    let before = view::frame(&app, SMALL);
    detail(&mut app).inspect = Some(Inspection::Detail(
        (0..100)
            .map(|i| format!("line {i:02}"))
            .collect::<Vec<_>>()
            .join("\n"),
    ));
    let mut previous = view::frame(&app, SMALL);
    at(&previous, 5, 7, "line 00");
    for (key, first) in [
        (Key::End, 89),
        (Key::Up, 88),
        (Key::PageUp, 77),
        (Key::PageDown, 88),
        (
            Key::Wheel {
                up: false,
                col: 30,
                row: 9,
            },
            89,
        ),
        (
            Key::Wheel {
                up: true,
                col: 30,
                row: 9,
            },
            88,
        ),
        (Key::Home, 0),
    ] {
        local(&mut app, key, SMALL);
        let frame = view::frame(&app, SMALL);
        at(&frame, 5, 7, &format!("line {first:02}"));
        at(&frame, 5, 17, &format!("line {:02}", first + 10));
        at(&frame, 5, 19, "Esc  Close");
        incremental(&previous, &frame);
        previous = frame;
    }
    for size in [(44, 12), (110, 50), (120, 42), (160, 48), (209, 58), SMALL] {
        let frame = view::frame(&app, size);
        position(&frame, "line 00");
        position(&frame, "Esc  Close");
        assert!(frame.cursor.is_none());
        local(&mut app, Key::End, size);
        position(&view::frame(&app, size), "line 99");
        local(&mut app, Key::Home, size);
    }
    let open = view::frame(&app, SMALL);
    local(&mut app, Key::Escape, SMALL);
    restored(&app, &before, &open);
}

#[test]
fn inspect_text_wraps_words_and_clips_at_grapheme_boundaries() {
    let mut app = page("Settings");
    let word = "a".repeat(65);
    let run = "x".repeat(69);
    detail(&mut app).inspect = Some(Inspection::Detail(format!("{word} second\n\n{run}界ก้🪷!")));
    let open = view::frame(&app, SMALL);
    let (x, y) = position(&open, "DETAIL");
    at(&open, x, y + 2, &format!("{word}     "));
    at(&open, x, y + 3, "second");
    at(&open, x, y + 4, &" ".repeat(70));
    at(&open, x, y + 5, &format!("{run}    "));
    at(&open, x, y + 6, "界ก้🪷!");
    let screen = ui::render(&open);
    for (offset, glyph) in [
        (0, Some("界")),
        (1, None),
        (2, Some("ก้")),
        (3, Some("🪷")),
        (4, None),
        (5, Some("!")),
    ] {
        assert_eq!(screen.cell(x + offset, y + 6).unwrap().text(), glyph);
    }
}

#[test]
fn pointer_and_filter_restore_the_right_parent() {
    let mut app = page("Settings");
    for ch in "/voice".chars() {
        local(&mut app, Key::Char(ch), WIDE);
    }
    let filter = view::frame(&app, WIDE);
    assert!(filter.cursor.is_some());
    position(&filter, "▌ Voice & audio");
    local(&mut app, Key::Enter, WIDE);
    local(&mut app, Key::Down, WIDE);
    let before = view::frame(&app, WIDE);
    let outside = position(&before, "Persona");
    assert!(atelier::at(&app.page_spots.borrow(), outside.1, outside.0).is_some());
    click(&mut app, position(&before, "↵  Inspect"), WIDE);
    let open = view::frame(&app, WIDE);
    assert!(open.cursor.is_none());
    let (col, row) = position(&open, "Microphone input");
    for key in [
        Key::MouseMove { col, row },
        Key::MouseDown { col, row },
        Key::MouseDrag { col: col + 1, row },
        Key::Click { col, row },
        Key::Function(2, false),
        Key::Paste("not a command".into()),
    ] {
        local(&mut app, key, WIDE);
    }
    click(&mut app, (col, row), WIDE);
    assert!(!app.finder_open());
    assert!(app.text_selection.is_none());
    position(&view::frame(&app, WIDE), "Microphone input");
    click(&mut app, outside, WIDE);
    restored(&app, &before, &open);
    local(&mut app, Key::Escape, WIDE);
    restored(&app, &filter, &before);
    local(&mut app, Key::Escape, WIDE);
    let unfiltered = view::frame(&app, WIDE);
    assert!(unfiltered.cursor.is_none());
    position(&unfiltered, "Appearance");
}

#[test]
fn keyboard_guide_reveals_the_current_binding_after_dismissal() {
    let mut app = page("Keyboard guide");
    for _ in 0..5 {
        local(&mut app, Key::Down, SMALL);
    }
    let before = view::frame(&app, SMALL);
    let selected = position(&before, "▌ Next action");
    let board = position(&before, "Board").1;
    assert!(before.lines[board].text.to_lowercase().contains("f4"));
    local(&mut app, Key::Enter, SMALL);
    let open = view::frame(&app, SMALL);
    position(&open, "Shift+Tab");
    app.apply_settings(Settings::with(
        json!({"theme":{"mode":"dark"},"animations":false,"keybinds":{"view_board":"f9"}}),
    ));
    let updated = view::frame(&app, SMALL);
    assert_eq!(
        terminal::cells(&open.lines[board], 80),
        terminal::cells(&updated.lines[board], 80)
    );
    local(&mut app, Key::Escape, SMALL);
    let after = view::frame(&app, SMALL);
    at(&after, selected.0, selected.1, "▌ Next action");
    assert!(after.lines[board].text.to_lowercase().contains("f9"));
    incremental(&updated, &after);
}

#[test]
fn field_editor_has_its_own_cursor_and_cancels_without_generation() {
    let mut app = page("Generate prompt");
    let before = view::frame(&app, SMALL);
    local(&mut app, Key::Enter, SMALL);
    local(&mut app, Key::Paste("ก้界🪷".into()), SMALL);
    let editor = view::frame(&app, SMALL);
    at(&editor, 6, 11, "ก้界🪷");
    assert_eq!(editor.cursor, Some((11, 11)));
    let cancel = position(&editor, "Esc  Cancel");
    click(&mut app, cancel, SMALL);
    restored(&app, &before, &editor);
}

#[test]
fn non_modal_tints_keep_their_text() {
    let mut canvas = Canvas::new((22, 4));
    canvas.text(1, 1, 21, "Aก้界🪷Z", INFO, true);
    canvas.text(1, 2, 21, "ordinary", INFO, false);
    canvas.band(1, 1, 7, SELECTED);
    canvas.sheet((0, 0, 22, 4), ("", TEXT));
    let frame = canvas.frame(None);
    at(&frame, 1, 1, "Aก้界🪷Z");
    at(&frame, 1, 2, "ordinary");
    for (y, width, bg, bold) in [(1, 7, SELECTED, true), (2, 8, SHEET, false)] {
        let cells = terminal::cells(&frame.lines[y], frame.width);
        assert!(
            cells[1..1 + width]
                .iter()
                .all(|(style, _)| *style == dialog::style(INFO, bg, bold))
        );
    }
}
