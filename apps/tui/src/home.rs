use crate::{
    atelier::{self, ComposerBox, Hotspot, Intent},
    chrome::{ACTIVE, BACKGROUND, INFO, LABEL, SELECTED, SUBDUED, TEXT, WARNING},
    projects::Canvas,
    session::{App, Modal},
    terminal::{self, Frame},
    view,
};

pub(crate) const WORDMARK: [&str; 6] = [
    "██╗   ██╗ ██████╗ ██████╗ ██████╗ ██╗███╗   ██╗ ██████╗ ",
    "╚██╗ ██╔╝██╔════╝██╔═══██╗██╔══██╗██║████╗  ██║██╔════╝ ",
    " ╚████╔╝ ██║     ██║   ██║██║  ██║██║██╔██╗ ██║██║  ███╗",
    "  ╚██╔╝  ██║     ██║   ██║██║  ██║██║██║╚██╗██║██║   ██║",
    "   ██║   ╚██████╗╚██████╔╝██████╔╝██║██║ ╚████║╚██████╔╝",
    "   ╚═╝    ╚═════╝ ╚═════╝ ╚═════╝ ╚═╝╚═╝  ╚═══╝ ╚═════╝ ",
];
pub(crate) struct Recent {
    pub id: String,
    pub title: String,
    pub place: String,
    pub when: String,
    pub state: &'static str,
}

pub(crate) fn cards(app: &App) -> Vec<Recent> {
    let now = app.presentation_time();
    let mut roots = crate::switcher::known_roots(app)
        .into_iter()
        .filter(|session| {
            session["origin"] != "dots-unattributed"
                && crate::wire::field(session, "id")
                    .is_some_and(|id| !crate::switcher::suppressed(app, id))
        })
        .collect::<Vec<_>>();
    roots.sort_by_key(|session| std::cmp::Reverse(session["time"]["updated"].as_u64()));
    roots
        .into_iter()
        .take(3)
        .filter_map(|session| {
            let id = crate::wire::field(&session, "id")?.to_owned();
            let directory = crate::wire::field(&session["location"], "directory").unwrap_or("");
            let place = std::path::Path::new(directory)
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default();
            Some(Recent {
                state: crate::switcher::state(app, &id),
                title: terminal::safe(
                    crate::wire::field(&session, "title").unwrap_or("Untitled Session"),
                ),
                place: terminal::safe(&place),
                when: session["time"]["updated"]
                    .as_u64()
                    .map(|updated| crate::switcher::relative(updated, now.max(updated)))
                    .unwrap_or_default(),
                id,
            })
        })
        .collect()
}

pub(crate) struct Geometry {
    pub composer: ComposerBox,
    repair: Vec<terminal::Line>,
    title: Option<usize>,
    art: usize,
    sky_top: usize,
    exposed: usize,
    recents: usize,
    pub tray: std::ops::Range<usize>,
}

pub(crate) fn geometry(app: &App, size: (usize, usize)) -> Geometry {
    let _layout = atelier::layout_scope(app, size);
    let (x, y, w, h) = atelier::page_geometry(size);
    let width = w.min(110);
    let left = x + (w - width) / 2;
    let mut repair = app
        .repair_notice
        .as_deref()
        .map_or_else(Vec::new, |notice| view::repair_lines(notice, width));
    let rows = h.min(5);
    repair.truncate(h.saturating_sub(rows));
    let h = h - repair.len();
    let y = y + repair.len();
    let tray = crate::view::tray_rows(app, h.saturating_sub(rows + 1));
    let remaining = h.saturating_sub(rows + tray);
    let heading = if remaining >= 14 {
        4
    } else if remaining >= 3 {
        3
    } else {
        0
    };
    let headroom = usize::from(remaining > 6);
    let usable = h - headroom;
    let recent_room = remaining.saturating_sub(heading + headroom);
    let art = if app.settings.braille_wires() && width >= 20 && recent_room >= 6 {
        ((width * 13 + 55) / 110)
            .clamp(4, 14)
            .min(recent_room.saturating_sub(3))
    } else {
        0
    };
    let recent = (recent_room - art).min(7);
    let exposed = (art as f64 * crate::intro::Fold::Home.value(app)).round() as usize;
    let extent = if art > 0 { exposed.max(1) } else { 0 };
    let gap = usize::from(art > 0 && recent_room > art + recent);
    let height = extent + gap + heading + tray + rows + recent;
    let first = y + headroom + usable.saturating_sub(height) / 2;
    let title = first + extent + gap;
    let top = title + heading + tray;
    Geometry {
        composer: ComposerBox::new(left, top, width, rows),
        repair,
        title: (heading > 0).then_some(title),
        sky_top: first,
        art,
        exposed,
        recents: top + rows + usize::from(recent >= 4),
        tray: top - tray..top,
    }
}

fn centered(
    paper: &mut Canvas,
    row: usize,
    value: &str,
    ink: crate::style::Color,
    bold: bool,
) -> std::ops::Range<usize> {
    let width = paper.width();
    let text = terminal::trim_cells(value, width);
    let start = width.saturating_sub(terminal::cell_width(&text)) / 2;
    let end = paper.text(start, row, width, &text, ink, bold);
    start..end
}

pub(crate) fn frame(
    app: &App,
    size: (usize, usize),
    entries: &[crate::slash::Entry],
) -> (Frame, Vec<Hotspot>) {
    let _layout = atelier::layout_scope(app, size);
    let (x, y, width, height) = atelier::page_geometry(size);
    let Geometry {
        composer,
        repair,
        title,
        art,
        sky_top,
        exposed,
        recents,
        tray,
    } = geometry(app, size);
    let mut canvas = Canvas::filled((width, height), BACKGROUND);
    let mut hits = Vec::new();
    if let Some(row) = title.map(|t| t - y) {
        if art > 0 {
            let top = sky_top - y;
            crate::intro::Landscape {
                left: composer.x - x,
                top,
                width: composer.width,
                height: art,
                rows: exposed,
                small: false,
            }
            .draw(app, &mut canvas, &mut hits, size, (x, y));
        }
        centered(&mut canvas, row, "Start a conversation", TEXT, true);
        let label = match crate::drafting::home_copy_name(app) {
            Some(name) => format!("New copy: {}", terminal::safe(name)),
            None => atelier::repo(app),
        };
        let range = centered(
            &mut canvas,
            row + if composer.y - y >= row + 4 { 2 } else { 1 },
            if label.is_empty() {
                "Choose a workspace"
            } else {
                &label
            },
            LABEL,
            false,
        );
        if !range.is_empty() {
            hits.push(Hotspot {
                row: row + if composer.y - y >= row + 4 { 2 } else { 1 },
                cols: range,
                intent: Intent::Destination("spaces"),
            });
        }
    }
    let rows = (y + height).saturating_sub(recents);
    if rows > 0 {
        let recent = cards(app);
        let span = width.min(78);
        let left = (width - span) / 2;
        let end = left + span;
        if recent.is_empty() {
            let (text, ink) = if let Some(error) = app.session_list_error.as_deref() {
                (
                    format!("Sessions unavailable: {} · Retry", terminal::safe(error)),
                    WARNING,
                )
            } else if app.online && !app.sessions_loaded {
                ("Loading recent Sessions…".into(), LABEL)
            } else {
                ("Session library →".into(), INFO)
            };
            let cols = centered(&mut canvas, recents - y, &text, ink, false);
            hits.push(Hotspot {
                row: recents - y,
                cols,
                intent: Intent::Destination("sessions"),
            });
        }
        let step = if rows >= recent.len() * 2 { 2 } else { 1 };
        for (i, card) in recent.iter().enumerate().take(rows) {
            let row = recents - y + i * step;
            if row >= height {
                break;
            }
            let intent = Intent::Switch(card.id.clone());
            let selected = app.action_focus().map_or(i == 0, |focus| focus == &intent);
            if selected {
                canvas.band(left, row, span, SELECTED);
                canvas.text(left, row, end, "▌", ACTIVE, false);
            }
            let state = if !app.online {
                "Offline"
            } else if card.state != "idle" {
                card.state
            } else {
                &card.when
            };
            let state = terminal::trim_cells(state, span * 39 / 100);
            let value = end.saturating_sub(4 + terminal::cell_width(&state));
            let title = if card.place.is_empty()
                || card.place == atelier::repo(app).split("  /  ").next().unwrap_or("")
            {
                card.title.clone()
            } else {
                format!("{} / {}", card.title, card.place)
            };
            canvas.text(
                left + 2,
                row,
                value.saturating_sub(2),
                &terminal::trim_cells(&title, value.saturating_sub(left + 4)),
                if selected { TEXT } else { SUBDUED },
                selected,
            );
            if value > left + 2 {
                canvas.text(
                    value,
                    row,
                    end,
                    &state,
                    if selected { ACTIVE } else { LABEL },
                    false,
                );
            }
            if span > 3 {
                canvas.text(
                    end - 2,
                    row,
                    end,
                    "›",
                    if selected { ACTIVE } else { SUBDUED },
                    false,
                );
            }
            hits.push(Hotspot {
                row,
                cols: left..end,
                intent,
            });
        }
    }
    let mut frame = atelier::page_frame(app, size, "New session", 0, canvas.frame(None), 0);
    atelier::page_hits(app, size, 0, hits);
    let notice_end = y + repair.len();
    for (i, line) in repair.into_iter().enumerate() {
        atelier::put(&mut frame, composer.x, y + i, composer.width, line);
    }
    if app.clipboard_notice.is_some() && tray.start > notice_end {
        atelier::put(
            &mut frame,
            composer.x,
            tray.start - 1,
            composer.width,
            view::clipboard_notice(app, composer.width),
        );
    }
    if !tray.is_empty() {
        for (row, line) in tray.zip(crate::image_view::tray(app, composer.width)) {
            atelier::put(&mut frame, composer.x, row, composer.width, line);
        }
    }
    composer.paint(app, &mut frame, matches!(app.modal, Modal::None));
    composer.completions(app, &mut frame, entries);
    let hits = app.page_spots.borrow().clone();
    (frame, hits)
}
