use crate::style::{Color, ContentStyle};
use crate::{
    chrome,
    graphics::{Picture, Slice, decode, store::Image},
    pictures::{self, Preview, Remote, Source, THUMB_COLS, THUMB_GAP},
    session::{App, Modal},
    terminal::{self, Frame, Key, Line},
};

pub(crate) const TRAY_LEFT: usize = 3;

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
    let text = terminal::safe(text);
    if terminal::cell_width(&text) <= room {
        return text;
    }
    let mut kept = terminal::trim_cells(&text, room.saturating_sub(1));
    kept.push('…');
    kept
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

fn source(app: &App, preview: &Preview) -> Result<(Image, String), String> {
    match &preview.source {
        Source::Draft(index) => app
            .draft
            .images()
            .get(*index)
            .map(|file| (app.pictures.local(file), file.name.clone()))
            .ok_or_else(|| "Attachment was removed".to_owned()),
        Source::Picture(picture, name) => match picture {
            Picture::Ready(image) => Ok((image.clone(), name.clone())),
            Picture::Missing(reason) => Err(reason.to_string()),
            Picture::Attachment(digest) => match app.pictures.remote(digest) {
                Some(Remote::Ready(image)) => Ok((image.clone(), name.clone())),
                Some(Remote::Failed(error)) => Err(error.clone()),
                Some(Remote::Loading) | None => Err("Loading image…".to_owned()),
            },
        },
    }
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
        return Frame {
            width,
            lines,
            cursor: None,
        };
    }
    let found = source(app, preview);
    let name = found.as_ref().map_or("Image", |(_, name)| name.as_str());
    let mode = if preview.original {
        "original".to_owned()
    } else if preview.zoom == 0 {
        "fit".to_owned()
    } else {
        format!("{}×", 1_u32 << preview.zoom)
    };
    let count = match preview.source {
        Source::Draft(index) => format!("  {} of {}", index + 1, app.draft.images().len()),
        Source::Picture(..) => String::new(),
    };
    lines[0] = chrome::line(
        vec![
            (style(chrome::TEXT, background), " ".repeat(TRAY_LEFT)),
            (
                style(chrome::TEXT, background),
                fit(&format!("{name}  ·  {mode}{count}"), width - TRAY_LEFT * 2),
            ),
        ],
        width,
        background,
    );
    let footer = match preview.source {
        Source::Draft(_) => {
            "Esc close · = − zoom · 0 fit · 1 original · ←↑↓→ pan · Tab next · Delete remove"
        }
        Source::Picture(..) => "Esc close · = − zoom · 0 fit · 1 original · ←↑↓→ pan",
    };
    lines[height - 1] = chrome::line(
        vec![
            (style(chrome::SUBDUED, background), " ".repeat(TRAY_LEFT)),
            (
                style(chrome::SUBDUED, background),
                fit(footer, width - TRAY_LEFT * 2),
            ),
        ],
        width,
        background,
    );
    let box_cols = width - TRAY_LEFT * 2;
    let box_rows = height - 4;
    match found {
        Ok((image, name)) => {
            let crop = app.pictures.crop(&image, preview, (box_cols, box_rows));
            let size = crop
                .map(|rect| (rect.width, rect.height))
                .or_else(|| app.pictures.size(&image));
            let (cols, rows) = size.map_or((box_cols, box_rows), |size| {
                let (cell_width, cell_height) = app.pictures.cell();
                let (fit_width, fit_height) = decode::fit(
                    size,
                    (box_cols as u32 * cell_width, box_rows as u32 * cell_height),
                    preview.original || preview.zoom > 0,
                );
                (
                    (fit_width.div_ceil(cell_width) as usize).clamp(1, box_cols),
                    (fit_height.div_ceil(cell_height) as usize).clamp(1, box_rows),
                )
            });
            let left = TRAY_LEFT + (box_cols - cols) / 2;
            let top = 2 + (box_rows - rows) / 2;
            for mut slice in Slice::rows(
                Picture::Ready(image.clone()),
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
            lines[height / 2] = chrome::line(
                vec![
                    (style(chrome::SUBDUED, background), " ".repeat(TRAY_LEFT)),
                    (style(chrome::SUBDUED, background), fit(&message, box_cols)),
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
    app.modal = Modal::Image(Preview::new(Source::Picture(picture, name.to_owned())));
}

pub(crate) fn picture_at(line: &Line, col: usize) -> Option<(Picture, String)> {
    line.images
        .iter()
        .find(|slice| (usize::from(slice.col)..usize::from(slice.col + slice.cols)).contains(&col))
        .map(|slice| (slice.picture.clone(), slice.label.to_string()))
}

pub(crate) fn resolve(app: &App, frame: &mut Frame) {
    for slice in frame.lines.iter_mut().flat_map(|line| &mut line.images) {
        app.pictures.resolve(&mut slice.picture);
    }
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
        Key::Escape => app.modal = Modal::None,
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
    fn landing_screen_shows_the_draft_tray_above_the_composer_rule() {
        let app = app();
        let frame = crate::view::landing_frame(&app, (80, 30), &[]);
        let rule = frame
            .lines
            .iter()
            .position(|line| line.text.starts_with('─'))
            .unwrap();
        let rows = frame
            .lines
            .iter()
            .enumerate()
            .filter(|(_, line)| !line.images.is_empty())
            .map(|(index, _)| index)
            .collect::<Vec<_>>();
        assert!(!rows.is_empty());
        assert!(
            rows.iter()
                .all(|row| (rule - 1 - pictures::THUMB_ROWS..rule - 1).contains(row)),
            "{rows:?} rule {rule}"
        );
        assert!(frame.lines[rule - 1].text.contains("2 blue.png"));
        assert!(
            crate::view::landing_frame(&app, (80, 12), &[])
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
        assert!(fitted.lines[0].text.contains("fit  1 of 2"));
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
        assert!(zoomed.lines[0].text.contains("2×"));
        key(&mut app, &Key::Tab);
        assert!(
            frame(&app).lines[0]
                .text
                .contains("blue.png  ·  fit  2 of 2")
        );
        key(&mut app, &Key::Delete);
        assert_eq!(app.draft.images().len(), 1);
        assert!(frame(&app).lines[0].text.contains("1 of 1"));
        key(&mut app, &Key::Delete);
        assert!(matches!(app.modal, Modal::None));
        assert!(app.draft.images().is_empty());
    }
}
