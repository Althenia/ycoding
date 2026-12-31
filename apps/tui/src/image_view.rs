use crate::style::{Color, ContentStyle};
use crate::{
    chrome,
    graphics::{Picture, Slice, decode, store::Image},
    pictures::{self, Preview, Remote, Save, Source, THUMB_COLS, THUMB_GAP},
    session::{App, Modal},
    terminal::{self, Frame, Key, Line},
};

pub(crate) const TRAY_LEFT: usize = 3;

pub(crate) fn brand_mark(frame: &mut Frame, left: usize, wide: bool) {
    static MARKS: std::sync::LazyLock<[Vec<Slice>; 3]> = std::sync::LazyLock::new(|| {
        let bytes = include_bytes!("../../../assets/brand/ycoding-mark-256.png");
        let picture = Picture::Ready(Image::new(bytes.as_slice().into()));
        [
            (2, 2, 1, chrome::BACKGROUND),
            (4, 2, 1, chrome::BACKGROUND),
            (2, 5, 3, chrome::CHROME),
        ]
        .map(|(col, cols, rows, bg)| {
            Slice::rows(picture.clone(), "Y", col, cols, rows, rgb(bg)).collect()
        })
    });
    let (top, index) = match (wide, left) {
        (true, _) => (0, 2),
        (false, 2) => (1, 0),
        (false, 4) => (1, 1),
        _ => return,
    };
    if !wide
        && !frame
            .lines
            .get(top)
            .is_some_and(|line| line.text.trim_start().starts_with("▚▞"))
    {
        return;
    }
    for (line, slice) in frame.lines.iter_mut().skip(top).zip(&MARKS[index]) {
        line.mark = Some(slice);
    }
}

fn rgb(color: Color) -> [u8; 3] {
    match color {
        Color::Rgb { r, g, b } => [r, g, b],
        _ => [0, 0, 0],
    }
}

fn style(fg: Color, bg: Color) -> ContentStyle {
    ContentStyle {
        foreground_color: Some(fg),
        background_color: Some(bg),
        ..ContentStyle::default()
    }
}

fn fit(text: &str, room: usize) -> String {
    terminal::trim_cells(&terminal::safe(text), room)
}

pub(crate) fn draft_images(app: &App) -> Vec<(Image, String)> {
    app.draft
        .images()
        .iter()
        .map(|file| (app.pictures.local(file), file.name.clone()))
        .collect()
}

pub(crate) fn tray(app: &App, width: usize) -> Vec<Line> {
    let files = draft_images(app);
    if files.is_empty() {
        return Vec::new();
    }
    let background = chrome::BACKGROUND;
    if app.settings.graphics_mode() == "text" {
        let mut spans = vec![(style(chrome::SUBDUED, background), " ".repeat(TRAY_LEFT))];
        let mut used = TRAY_LEFT;
        for (index, (_, name)) in files.iter().enumerate() {
            let chip = format!("[{} {}]", index + 1, terminal::safe(name));
            let room = width.saturating_sub(used);
            if room < 4 {
                break;
            }
            let chip = fit(&chip, room);
            used += terminal::cell_width(&chip);
            spans.push((style(chrome::SUBDUED, background), chip));
            if used + 2 <= width {
                spans.push((style(chrome::SUBDUED, background), "  ".to_owned()));
                used += 2;
            }
        }
        return vec![chrome::line(spans, width, background)];
    }
    let rows = pictures::thumbnails(&app.pictures, &files, TRAY_LEFT, width, rgb(background));
    let mut lines = rows
        .into_iter()
        .map(|slices| chrome::empty(width).with_images(width, slices))
        .collect::<Vec<_>>();
    let mut spans = vec![(style(chrome::SUBDUED, background), " ".repeat(TRAY_LEFT))];
    let mut used = TRAY_LEFT;
    for (index, (_, name)) in files.iter().enumerate() {
        if used + THUMB_COLS > width {
            break;
        }
        let label = fit(&format!("{} {name}", index + 1), THUMB_COLS);
        let pad = THUMB_COLS - terminal::cell_width(&label);
        spans.push((style(chrome::SUBDUED, background), label));
        spans.push((
            style(chrome::SUBDUED, background),
            " ".repeat(pad + THUMB_GAP),
        ));
        used += THUMB_COLS + THUMB_GAP;
    }
    lines.push(chrome::line(spans, width, background));
    lines
}

fn generated<'a>(
    app: &'a App,
    original: &crate::attachment::Generated,
) -> Result<&'a Image, &'static str> {
    if !original.current(app) {
        return Err("Image unavailable in the current Session");
    }
    match app.pictures.remote(&original.digest) {
        Some(Remote::Ready(image)) if original.matches(app, image) => Ok(image),
        Some(Remote::Ready(_)) => Err("Original does not match the saved image"),
        Some(Remote::Failed(error)) if error.contains("timed out") => {
            Err("Attachment read timed out")
        }
        Some(Remote::Failed(_)) => Err("Could not read the original image"),
        Some(Remote::Deferred(_)) => Err("Too many images on screen"),
        Some(Remote::Loading) | None => Err("Loading image…"),
    }
}

const SAVE: &str = "dialog.image.save";
const ATTACH: &str = "dialog.image.attach";
const RETRY: &str = "dialog.image.retry";

pub(crate) fn is_action(commands: &[&str]) -> bool {
    commands
        .iter()
        .any(|name| matches!(*name, SAVE | ATTACH | RETRY))
}

fn actions(app: &App, preview: &Preview) -> Vec<(&'static str, String)> {
    let mut actions = Vec::new();
    let Source::Generated(original) = &preview.source else {
        return actions;
    };
    let mut add = |binding: &'static str, title: &str| {
        if let Some(key) = app.keymap.label(binding, false) {
            actions.push((binding, format!("{key} {title}")));
        }
    };
    if generated(app, original).is_ok() {
        if matches!(preview.save, None | Some(Save::Failed(_))) {
            add(SAVE, "save");
        }
        if !crate::composer::worker(app) {
            add(ATTACH, "attach");
        }
    } else if original.current(app)
        && matches!(
            app.pictures.remote(&original.digest),
            Some(Remote::Failed(_))
        )
    {
        add(RETRY, "retry");
    }
    actions
}

fn inset(width: usize) -> usize {
    if width < 20 { 1 } else { TRAY_LEFT }
}

pub(crate) fn preview_frame(
    app: &App,
    preview: &Preview,
    (width, height): (usize, usize),
) -> Frame {
    let background = chrome::CHROME;
    let blank = || chrome::line(Vec::new(), width, background);
    let mut lines = (0..height).map(|_| blank()).collect::<Vec<_>>();
    if height < 6 || width < 12 {
        if let Some(header) = lines.first_mut() {
            let close = if width < 9 { "Esc" } else { "Esc close" };
            *header = chrome::line(
                vec![(style(chrome::SUBDUED, chrome::BAND), fit(close, width))],
                width,
                chrome::BAND,
            );
        }
        return Frame {
            width,
            lines,
            cursor: None,
        };
    }
    let (found, name, count) = match &preview.source {
        Source::Draft(index) => {
            let files = app.draft.images();
            let (found, name) = files.get(*index).map_or_else(
                || (Err("Attachment was removed".to_owned()), "Image"),
                |file| (Ok(app.pictures.local(file)), file.name.as_str()),
            );
            (
                found,
                name.to_owned(),
                format!("  {} of {}", index + 1, files.len()),
            )
        }
        Source::Generated(original) => (
            generated(app, original).cloned().map_err(str::to_owned),
            original.name.clone(),
            String::new(),
        ),
        Source::Picture(picture, name) => {
            let found = match picture {
                Picture::Ready(image) | Picture::Overlay(image) => Ok(image.clone()),
                Picture::Missing(reason) => Err(reason.to_string()),
                Picture::Attachment(digest) => match app.pictures.remote(digest) {
                    Some(Remote::Ready(image)) => Ok(image.clone()),
                    Some(Remote::Failed(error)) => Err(error.clone()),
                    Some(Remote::Deferred(_)) => Err(decode::Refusal::Exhausted.to_string()),
                    Some(Remote::Loading) | None => Err("Loading image…".to_owned()),
                },
            };
            (found, name.clone(), String::new())
        }
    };
    let mode = if preview.original {
        "original".to_owned()
    } else if preview.zoom == 0 {
        "fit".to_owned()
    } else {
        format!("{}×", 1_u32 << preview.zoom)
    };
    let dimensions = found
        .as_ref()
        .ok()
        .and_then(|image| app.pictures.size(image))
        .map(|(width, height)| format!("  ·  {width}×{height}"))
        .unwrap_or_default();
    let inset = inset(width);
    let close = if width < 20 { "Esc" } else { "Esc close" };
    let header_room = width - inset * 2 - terminal::cell_width(close) - 1;
    let title = fit(&name, header_room);
    let mut metadata = String::new();
    let available = header_room - terminal::cell_width(&title);
    for detail in [&format!("  ·  {mode}"), &dimensions, &count] {
        if terminal::cell_width(&metadata) + terminal::cell_width(detail) <= available {
            metadata.push_str(detail);
        }
    }
    let padding = available + 1 - terminal::cell_width(&metadata);
    lines[0] = chrome::line(
        vec![
            (style(chrome::TEXT, chrome::BAND), " ".repeat(inset)),
            (style(chrome::TEXT, chrome::BAND), title),
            (style(chrome::SUBDUED, chrome::BAND), metadata),
            (style(chrome::SUBDUED, chrome::BAND), " ".repeat(padding)),
            (style(chrome::SUBDUED, chrome::BAND), close.to_owned()),
        ],
        width,
        chrome::BAND,
    );
    if let Some(save) = &preview.save {
        let text = match save {
            Save::Pending(_) => "Saving original…".into(),
            Save::Saved(name) => format!("Saved {name}"),
            Save::Unconfirmed => "Save not confirmed · check your files before saving again".into(),
            Save::Failed(reason) => reason.clone(),
        };
        lines[1] = chrome::line(
            vec![(
                style(chrome::SUBDUED, background),
                format!("{}{}", " ".repeat(inset), fit(&text, width - inset * 2)),
            )],
            width,
            background,
        );
    }
    let choices = actions(app, preview);
    let mut groups: Vec<&str> = choices.iter().map(|(_, text)| text.as_str()).collect();
    groups.extend(["= − zoom", "0 fit", "1 original", "←↑↓→ pan"]);
    if matches!(preview.source, Source::Draft(_)) {
        groups.extend(["Tab next", "Delete remove"]);
    }
    let mut footer = String::new();
    for group in groups {
        let separator = if footer.is_empty() { "" } else { "   " };
        if terminal::cell_width(&footer)
            + terminal::cell_width(separator)
            + terminal::cell_width(group)
            <= width - inset * 2
        {
            footer.push_str(separator);
            footer.push_str(group);
        }
    }
    lines[height - 1] = chrome::line(
        vec![
            (style(chrome::SUBDUED, chrome::BAND), " ".repeat(inset)),
            (style(chrome::SUBDUED, chrome::BAND), footer),
        ],
        width,
        chrome::BAND,
    );
    let box_cols = width - TRAY_LEFT * 2;
    let box_rows = height - 4;
    match found {
        Ok(image) if app.settings.graphics_mode() == "text" => {
            let detail = match app.pictures.info(&image) {
                Some((format, w, h)) => {
                    format!("{} · {w}×{h} px · {mode}", pictures::format_label(format))
                }
                None => format!("Image · {mode}"),
            };
            let rows = [
                format!("▣ {}", terminal::safe(&name)),
                detail,
                "Text fallback mode · Kitty graphics off".to_owned(),
            ];
            let start = (height / 2).saturating_sub(rows.len() / 2).max(2);
            for (offset, text) in rows.into_iter().enumerate() {
                let row = start + offset;
                if row + 1 >= height {
                    break;
                }
                let text = fit(&text, box_cols);
                let left = width.saturating_sub(terminal::cell_width(&text)) / 2;
                let ink = if offset == 0 {
                    chrome::TEXT
                } else {
                    chrome::SUBDUED
                };
                lines[row] = chrome::line(
                    vec![
                        (style(ink, background), " ".repeat(left)),
                        (style(ink, background), text),
                    ],
                    width,
                    background,
                );
            }
        }
        Ok(image) => {
            let crop = app.pictures.crop(&image, preview, (box_cols, box_rows));
            let size = crop
                .map(|rect| (rect.width, rect.height))
                .or_else(|| app.pictures.size(&image));
            let (cols, rows) = size.map_or((box_cols, box_rows), |size| {
                let (cell_width, cell_height) = app.pictures.cell();
                let (fit_width, fit_height) = decode::fit(
                    size,
                    (box_cols as u32 * cell_width, box_rows as u32 * cell_height),
                    !preview.original,
                );
                (
                    (fit_width.div_ceil(cell_width) as usize).clamp(1, box_cols),
                    (fit_height.div_ceil(cell_height) as usize).clamp(1, box_rows),
                )
            });
            let left = TRAY_LEFT + (box_cols - cols) / 2;
            let top = 2 + (box_rows - rows) / 2;
            for mut slice in Slice::rows(
                Picture::Ready(image),
                &name,
                left as u16,
                cols as u16,
                rows as u16,
                rgb(background),
            ) {
                slice.crop = crop;
                let row = top + usize::from(slice.row);
                lines[row] = blank().with_images(width, vec![slice]);
            }
        }
        Err(message) => {
            let message = fit(&message, box_cols);
            let left = (width - terminal::cell_width(&message)) / 2;
            lines[height / 2] = chrome::line(
                vec![
                    (style(chrome::SUBDUED, background), " ".repeat(left)),
                    (style(chrome::SUBDUED, background), message),
                ],
                width,
                background,
            );
        }
    }
    Frame {
        width,
        lines,
        cursor: None,
    }
}

pub(crate) fn open_draft(app: &mut App, index: usize) -> bool {
    if index >= app.draft.images().len() {
        return false;
    }
    app.modal = Modal::Image(Preview::new(Source::Draft(index)));
    true
}

pub(crate) fn open_picture(app: &mut App, picture: Picture, name: &str) {
    open(app, Source::Picture(picture, name.to_owned()));
}

pub(crate) fn open(app: &mut App, source: Source) {
    if let Source::Generated(image) = &source
        && !image.current(app)
    {
        app.status("This image is no longer available in this Session", true);
        return;
    }
    app.modal = Modal::Image(Preview::new(source));
}

pub(crate) fn picture_at(line: &Line, col: usize) -> Option<Source> {
    line.images
        .iter()
        .find(|slice| (usize::from(slice.col)..usize::from(slice.col + slice.cols)).contains(&col))
        .map(Source::from_slice)
}

pub(crate) fn resolve(app: &App, frame: &mut Frame) {
    for slice in frame.lines.iter_mut().flat_map(|line| &mut line.images) {
        if let Some(original) = &slice.generated {
            match generated(app, original) {
                Ok(image) => slice.picture = Picture::Ready(image.clone()),
                Err("Loading image…") => {}
                Err(reason) => slice.picture = Picture::Missing(reason.into()),
            }
        } else {
            app.pictures.resolve(&mut slice.picture);
        }
    }
}

pub(crate) fn edit(
    app: &mut App,
    pressed: &Key,
    prefixed: bool,
    (width, height): (usize, usize),
) -> Option<crate::files::Op> {
    let Modal::Image(preview) = &app.modal else {
        return None;
    };
    let commands = app.keymap.commands(prefixed, pressed);
    let inset = inset(width);
    if let Key::Click { row: 0, col } = *pressed {
        let close = if width < 12 || height < 6 {
            0..(if width < 9 { 3.min(width) } else { 9 })
        } else {
            let cells = if width < 20 { 3 } else { 9 };
            width.saturating_sub(inset + cells)..width.saturating_sub(inset)
        };
        if close.contains(&col) {
            key(app, &Key::Escape);
        }
        return None;
    }
    let mut left = inset;
    let action = actions(app, preview).into_iter().find_map(|(binding, text)| {
        if commands.contains(&binding) {
            return Some(binding);
        }
        let right = left + terminal::cell_width(&text);
        if right > width.saturating_sub(inset) || height < 6 || width < 12 {
            return None;
        }
        let hit = matches!(*pressed, Key::Click {row, col} if row + 1 == height && (left..right).contains(&col));
        left = right + 3;
        hit.then_some(binding)
    });
    let (Source::Generated(original), Some(action)) = (&preview.source, action) else {
        if !prefixed {
            key(app, pressed);
        }
        return None;
    };
    match action {
        RETRY => app.pictures.retry(&original.digest),
        SAVE => {
            let image = generated(app, original).ok()?.clone();
            let name = original.name.clone();
            if let Modal::Image(preview) = &mut app.modal {
                return Some(crate::files::save_image(preview, name, image));
            }
        }
        ATTACH => {
            let cursor = app.draft.visible_cursor().1;
            let file = crate::completion::Kind::File {
                uri: format!("{}{}", crate::attachment::MANAGED, original.digest),
                name: original.name.clone(),
                description: None,
                directory: false,
            };
            app.draft.complete(cursor, &file, false);
            if app.draft.visible_cursor().1 == cursor {
                app.status(
                    "The draft is full. Shorten it before attaching an image.",
                    true,
                );
                return None;
            }
            app.compose_with_media();
            crate::graphics::retire();
        }
        _ => {}
    }
    None
}

pub(crate) fn key(app: &mut App, key: &Key) {
    let commands = app.keymap.commands(false, key);
    let has = |name: &str| commands.contains(&name);
    let draft_count = app.draft.images().len();
    let Modal::Image(preview) = &mut app.modal else {
        return;
    };
    const STEP: u16 = 100;
    let pan = |value: u16, forward: bool| {
        if forward {
            value.saturating_add(STEP).min(1000)
        } else {
            value.saturating_sub(STEP)
        }
    };
    match key {
        Key::Escape => {
            app.modal = Modal::None;
            crate::graphics::retire();
        }
        Key::Left => preview.center.0 = pan(preview.center.0, false),
        Key::Right => preview.center.0 = pan(preview.center.0, true),
        Key::Up => preview.center.1 = pan(preview.center.1, false),
        Key::Down => preview.center.1 = pan(preview.center.1, true),
        _ if has("dialog.image.zoom_in") => {
            preview.original = false;
            preview.zoom = (preview.zoom + 1).min(5);
        }
        _ if has("dialog.image.zoom_out") => {
            preview.original = false;
            preview.zoom = preview.zoom.saturating_sub(1);
        }
        _ if has("dialog.image.fit") => {
            preview.original = false;
            preview.zoom = 0;
            preview.center = (500, 500);
        }
        _ if has("dialog.image.original") => {
            preview.original = true;
            preview.zoom = 0;
        }
        _ if has("dialog.image.next") || has("dialog.image.previous") => {
            if let Source::Draft(index) = &mut preview.source
                && draft_count > 0
            {
                let forward = has("dialog.image.next");
                let next = if forward {
                    (*index + 1) % draft_count
                } else {
                    (*index + draft_count - 1) % draft_count
                };
                *preview = Preview::new(Source::Draft(next));
            }
        }
        _ if has("dialog.image.remove") => {
            if let Source::Draft(index) = preview.source {
                app.draft.remove_image(index);
                let left = app.draft.images().len();
                app.modal = if left == 0 {
                    crate::graphics::retire();
                    Modal::None
                } else {
                    Modal::Image(Preview::new(Source::Draft(index.min(left - 1))))
                };
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graphics::decode::tests::{png_bytes, solid};

    fn app() -> App {
        let mut app = App::new(
            ycoding_client::Location {
                directory: "/synthetic".into(),
                workspace_id: None,
            },
            crate::launch::Selection::Exact("ses_test".into()),
        );
        app.draft.insert("look ");
        app.draft.attach(
            [
                ("red\u{1b}[2J.png", [255, 0, 0, 255]),
                ("blue.png", [0, 0, 255, 255]),
            ]
            .into_iter()
            .map(|(name, color)| crate::clipboard::File {
                name: name.into(),
                mime: "image/png",
                bytes: png_bytes(&solid(80, 40, color)),
            })
            .collect(),
        );
        app.pictures.cell_px = (10, 20);
        app
    }

    #[test]
    fn preview_design_fit_uses_viewport_and_original_is_one_to_one() {
        let mut app = app();
        open_draft(&mut app, 1);
        let render = |app: &App| match &app.modal {
            Modal::Image(preview) => preview_frame(app, preview, (60, 20)),
            _ => panic!("preview closed"),
        };
        let fitted = render(&app);
        let slice = fitted
            .lines
            .iter()
            .find_map(|line| line.images.first())
            .unwrap();
        assert_eq!((slice.cols, slice.rows), (54, 14));
        assert!(fitted.lines[0].text.contains("80×40"));
        assert!(fitted.lines[0].text.contains("Esc"));
        key(&mut app, &Key::Char('1'));
        let original = render(&app);
        let slice = original
            .lines
            .iter()
            .find_map(|line| line.images.first())
            .unwrap();
        assert_eq!((slice.cols, slice.rows), (8, 2));
    }

    #[test]
    fn preview_design_narrow_footer_and_loading_keep_complete_labels() {
        let mut app = app();
        open_picture(
            &mut app,
            Picture::Attachment("synthetic".into()),
            "photo.png",
        );
        let Modal::Image(preview) = &app.modal else {
            panic!("preview closed")
        };
        let frame = preview_frame(&app, preview, (30, 12));
        assert!(frame.lines[0].text.contains("photo.png"));
        assert!(frame.lines[0].text.contains("Esc"));
        assert!(
            frame
                .lines
                .iter()
                .any(|line| line.text.contains("Loading image…"))
        );
        let footer = &frame.lines[11].text;
        assert!(!footer.contains('…'), "{footer}");
        let narrow = preview_frame(&app, preview, (12, 6));
        assert!(narrow.lines[0].text.contains("Esc"));
        assert!(!narrow.lines[5].text.contains('…'));
        let tiny = preview_frame(&app, preview, (11, 5));
        assert!(tiny.lines[0].text.contains("Esc"));
        assert!(tiny.lines.iter().all(|line| line.images.is_empty()));

        let band = |app: &App| {
            let frame = crate::view::frame(app, (60, 20));
            let grid = crate::testing::grid(&frame);
            assert_eq!(grid[(0, 0)].bg, grid[(0, 19)].bg);
            assert_ne!(grid[(0, 0)].bg, grid[(0, 10)].bg);
            grid[(0, 0)].bg
        };
        let dark = band(&app);
        app.system_light = true;
        assert_ne!(dark, band(&app));

        open_picture(
            &mut app,
            Picture::Missing("not found".into()),
            "missing.png",
        );
        let Modal::Image(preview) = &app.modal else {
            panic!("preview closed")
        };
        let failed = preview_frame(&app, preview, (60, 20));
        assert!(failed.lines[0].text.contains("missing.png"));
        assert!(failed.lines[10].text.contains("not found"));
    }

    #[test]
    fn tray_shows_each_draft_image_with_an_escaped_label() {
        let app = app();
        let rows = tray(&app, 60);
        assert_eq!(rows.len(), pictures::THUMB_ROWS + 1);
        let slices = rows[..3]
            .iter()
            .flat_map(|line| &line.images)
            .collect::<Vec<_>>();
        assert_eq!(slices.iter().filter(|slice| slice.row == 0).count(), 2);
        assert_eq!(slices[0].col, TRAY_LEFT as u16);
        assert_eq!(
            slices
                .iter()
                .find(|slice| slice.row == 0 && slice.col != TRAY_LEFT as u16)
                .unwrap()
                .col,
            (TRAY_LEFT + THUMB_COLS + THUMB_GAP) as u16
        );
        let label = &rows[3].text;
        assert!(label.contains("1 red\\u{"), "{label}");
        assert!(!label.contains('\u{1b}'));
        assert!(label.contains("2 blue.png"));
        assert!(
            tray(
                &App::new(
                    ycoding_client::Location {
                        directory: "/synthetic".into(),
                        workspace_id: None,
                    },
                    crate::launch::Selection::Exact("ses_test".into()),
                ),
                60
            )
            .is_empty()
        );
    }

    #[test]
    fn landing_screen_shows_the_draft_tray_above_the_composer_sheet() {
        let app = app();
        let frame = crate::home::frame(&app, (80, 30), &[]).0;
        let rule = frame
            .lines
            .iter()
            .position(|line| line.text.contains("look"))
            .unwrap()
            - 1;
        assert!(frame.lines[rule].text.trim_start().starts_with('▌'));
        let rows = frame
            .lines
            .iter()
            .enumerate()
            .filter(|(_, line)| !line.images.is_empty())
            .map(|(index, _)| index)
            .collect::<Vec<_>>();
        assert_eq!(rows, [rule - 4, rule - 3]);
        assert!(frame.lines[rule - 2].images.is_empty());
        for row in rows {
            assert_eq!(frame.lines[row].images.len(), 2);
        }
        assert!(frame.lines[rule - 1].text.contains("2 blue.png"));
        assert!(
            crate::home::frame(&app, (80, 12), &[])
                .0
                .lines
                .iter()
                .all(|line| line.images.is_empty())
        );
    }

    #[test]
    fn preview_keys_zoom_pan_cycle_and_remove_draft_images() {
        let mut app = app();
        assert!(open_draft(&mut app, 0));
        let frame = |app: &App| match &app.modal {
            Modal::Image(preview) => preview_frame(app, preview, (60, 20)),
            _ => panic!("preview closed"),
        };
        let fitted = frame(&app);
        let slices = fitted
            .lines
            .iter()
            .flat_map(|line| &line.images)
            .collect::<Vec<_>>();
        assert_eq!(slices.len(), slices[0].rows as usize);
        assert!(slices.iter().all(|slice| slice.crop.is_none()));
        assert_eq!(
            fitted.lines[0].text,
            "   red\\u{1b}[2J.png  ·  fit  ·  80×40  1 of 2   Esc close   "
        );
        let Modal::Image(preview) = &app.modal else {
            panic!("preview closed")
        };
        assert_eq!(
            preview_frame(&app, preview, (49, 20)).lines[0].text,
            "   red\\u{1b}[2J.png  ·  fit  1 of 2  Esc close   "
        );
        key(&mut app, &Key::Char('='));
        key(&mut app, &Key::Right);
        let zoomed = frame(&app);
        let crop = zoomed
            .lines
            .iter()
            .find_map(|line| line.images.first())
            .unwrap()
            .crop
            .unwrap();
        assert_eq!((crop.x, crop.width, crop.height), (28, 40, 20));
        assert_eq!(
            zoomed.lines[0].text,
            "   red\\u{1b}[2J.png  ·  2×  ·  80×40  1 of 2    Esc close   "
        );
        key(&mut app, &Key::Tab);
        assert_eq!(
            frame(&app).lines[0].text,
            format!(
                "   blue.png  ·  fit  ·  80×40  2 of 2{}Esc close   ",
                " ".repeat(11)
            )
        );
        key(&mut app, &Key::Delete);
        assert_eq!(app.draft.images().len(), 1);
        assert_eq!(
            frame(&app).lines[0].text,
            "   red\\u{1b}[2J.png  ·  fit  ·  80×40  1 of 1   Esc close   "
        );
        key(&mut app, &Key::Delete);
        assert!(matches!(app.modal, Modal::None));
        assert!(app.draft.images().is_empty());
    }

    #[test]
    fn text_fallback_mode_renders_artifact_metadata_and_text_chips_without_slices() {
        let mut app = app();
        app.settings = crate::settings::Settings::with(serde_json::json!({
            "terminal": { "graphics": "text" }
        }));
        let chips = tray(&app, 60);
        assert_eq!(chips.len(), 1);
        assert!(chips.iter().all(|line| line.images.is_empty()));
        assert!(chips[0].text.contains("1 red\\u{"), "{}", chips[0].text);
        assert!(chips[0].text.contains("2 blue.png"), "{}", chips[0].text);

        assert!(open_draft(&mut app, 1));
        let Modal::Image(preview) = &app.modal else {
            panic!("preview closed")
        };
        let frame = preview_frame(&app, preview, (60, 20));
        assert!(frame.lines.iter().all(|line| line.images.is_empty()));
        let text = frame
            .lines
            .iter()
            .map(|line| line.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("blue.png"), "{text}");
        assert!(text.contains("PNG"), "{text}");
        assert!(text.contains("80×40"), "{text}");
        assert!(text.contains("Text fallback"), "{text}");
    }
}
