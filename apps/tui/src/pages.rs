use crate::{
    account::{self, Body},
    chrome::LABEL,
    dialog::{self, PANEL, Panel, SUBDUED, TEXT, row, style},
    style::ContentStyle,
    terminal::{Editor, Key, Line},
};

pub(crate) const SPLIT: usize = 100;
const LIST: usize = 30;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PageId {
    Appearance,
    Workspace,
    Notifications,
    Shortcuts,
    Office,
    Models,
    Agents,
    Voice,
    Meetings,
    LiveControl,
    Machine,
    Integrations,
    Privacy,
    App,
    Account,
}

pub(crate) const PAGES: [(PageId, &str, &str, &str); 15] = [
    (
        PageId::Appearance,
        "Preferences",
        "Appearance",
        "theme color dark light motion sidebar",
    ),
    (
        PageId::Workspace,
        "Preferences",
        "Workspace",
        "autonomy sandbox goal tool calls paste",
    ),
    (
        PageId::Notifications,
        "Preferences",
        "Notifications",
        "attention sound alerts",
    ),
    (
        PageId::Shortcuts,
        "Preferences",
        "Keyboard shortcuts",
        "keys bindings",
    ),
    (PageId::Office, "Preferences", "Office", "team floor"),
    (
        PageId::Models,
        "Intelligence",
        "Models & providers",
        "model reasoning profile quota usage",
    ),
    (
        PageId::Agents,
        "Intelligence",
        "Agents & skills",
        "agent skill memory",
    ),
    (
        PageId::Voice,
        "Intelligence",
        "Voice & audio",
        "microphone speech",
    ),
    (
        PageId::Meetings,
        "Intelligence",
        "Meetings",
        "recap transcript",
    ),
    (
        PageId::LiveControl,
        "Intelligence",
        "Live Control",
        "browser computer",
    ),
    (
        PageId::Machine,
        "System",
        "Machine & pairing",
        "runtime remote device wake",
    ),
    (
        PageId::Integrations,
        "System",
        "Integrations",
        "plugins mcp dots browser permissions",
    ),
    (
        PageId::Privacy,
        "System",
        "Privacy & permissions",
        "grants accessibility saved decisions",
    ),
    (
        PageId::App,
        "System",
        "App & diagnostics",
        "version update connection debug status",
    ),
    (
        PageId::Account,
        "Account",
        "Account & devices",
        "sign in invitation pair",
    ),
];

#[derive(Default)]
pub(crate) struct Frame {
    pub(crate) on_list: bool,
    pub(crate) from_list: bool,
    searching: bool,
    query: Editor,
    at: usize,
}

pub(crate) enum Step {
    Stay,
    Open(PageId),
    Close,
    Pass(Key),
}

pub(crate) struct Content<'a> {
    pub(crate) title: &'a str,
    pub(crate) body: Vec<Body<'a>>,
    pub(crate) hint: &'a str,
    pub(crate) scroll: usize,
}

pub(crate) fn split(size: (usize, usize)) -> bool {
    size.0 >= SPLIT
}

fn matches(query: &str) -> Vec<usize> {
    let query = query.to_lowercase();
    PAGES
        .iter()
        .enumerate()
        .filter(|(_, (_, _, title, keywords))| {
            title.to_lowercase().contains(&query) || keywords.contains(&query)
        })
        .map(|(index, _)| index)
        .collect()
}

fn position(page: PageId) -> usize {
    PAGES
        .iter()
        .position(|(id, ..)| *id == page)
        .unwrap_or_default()
}

pub(crate) fn listed(current: PageId) -> Frame {
    Frame {
        on_list: true,
        at: position(current),
        ..Frame::default()
    }
}

struct Entry {
    page: Option<PageId>,
    text: String,
    ink: ContentStyle,
}

fn entries(frame: &Frame, current: PageId, height: usize) -> Vec<Entry> {
    let query = frame.query.text();
    let plain = |text: String, ink| Entry {
        page: None,
        text,
        ink,
    };
    let search = if frame.searching || !query.is_empty() {
        plain(format!("Search: {query}"), style(TEXT, PANEL, true))
    } else {
        plain("/ Search settings".into(), style(SUBDUED, PANEL, false))
    };
    let mut rows = Vec::new();
    let mut group = "";
    let mut focus = 0;
    for index in matches(&query) {
        let (page, section, title, _) = PAGES[index];
        if section != group {
            group = section;
            rows.push(plain(section.into(), style(LABEL, PANEL, true)));
        }
        let selected = frame.on_list && index == frame.at;
        if selected || (!frame.on_list && page == current) {
            focus = rows.len();
        }
        let mark = if selected { "› " } else { "  " };
        rows.push(Entry {
            page: Some(page),
            text: format!("{mark}{title}"),
            ink: style(TEXT, PANEL, selected || page == current),
        });
    }
    if rows.is_empty() {
        rows.push(plain(
            "No matching page".into(),
            style(SUBDUED, PANEL, false),
        ));
    }
    let room = height.saturating_sub(3).max(1);
    let skip = focus.saturating_sub(room.saturating_sub(1));
    let mut entries = vec![search, plain(String::new(), style(TEXT, PANEL, false))];
    entries.extend(rows.into_iter().skip(skip).take(room));
    entries
}

fn column(frame: &Frame, current: PageId, width: usize, height: usize) -> Vec<Line> {
    let mut lines = vec![row(width, Vec::new())];
    lines.extend(
        entries(frame, current, height)
            .into_iter()
            .map(|entry| row(width, vec![(2, entry.text, entry.ink)])),
    );
    lines.resize_with(height.max(lines.len()), || row(width, Vec::new()));
    lines.truncate(height);
    lines
}

pub(crate) fn panel(
    frame: &Frame,
    current: PageId,
    content: Content<'_>,
    size: (usize, usize),
) -> (Panel, usize) {
    let (_, _, width, height) = dialog::page_geometry(size);
    if !split(size) && frame.on_list {
        let mut lines = column(frame, current, width, height.saturating_sub(1));
        lines.push(row(
            width,
            vec![(
                2,
                "↑↓ select · enter open · / search · esc close".into(),
                style(SUBDUED, PANEL, false),
            )],
        ));
        let panel = Panel {
            x: 0,
            y: 0,
            width,
            lines,
            cursor: None,
        };
        return (panel.paged(size), 0);
    }
    let left = if split(size) { LIST } else { 0 };
    let (mut panel, overflow) = account::sheet_within(
        content.title,
        content.body,
        content.hint,
        content.scroll,
        width - left,
        height,
    );
    if left > 0 {
        let mut list = column(frame, current, left, panel.lines.len()).into_iter();
        for line in &mut panel.lines {
            let Some(mut joined) = list.next() else {
                break;
            };
            joined.text.push_str(&line.text);
            joined.spans.append(&mut line.spans);
            *line = joined;
        }
        panel.width = width;
        panel.cursor = panel.cursor.map(|(x, y)| (x + left, y));
    }
    (panel.paged(size), overflow)
}

fn clicked(
    frame: &Frame,
    current: PageId,
    size: (usize, usize),
    col: usize,
    at: usize,
) -> Option<PageId> {
    let (x, y, width, height) = dialog::page_geometry(size);
    let listing = split(size) || frame.on_list;
    let right = if split(size) { x + LIST } else { x + width };
    if !listing || col < x || col >= right || at <= y {
        return None;
    }
    entries(frame, current, height)
        .get(at - y - 1)
        .and_then(|entry| entry.page)
}

fn step(frame: &mut Frame, forward: bool) {
    let shown = matches(&frame.query.text());
    let Some(last) = shown.len().checked_sub(1) else {
        return;
    };
    let now = shown.iter().position(|index| *index == frame.at);
    let next = match (now, forward) {
        (None, _) => 0,
        (Some(now), true) => (now + 1) % shown.len(),
        (Some(now), false) => now.checked_sub(1).unwrap_or(last),
    };
    frame.at = shown[next];
}

fn open(frame: &mut Frame, page: PageId) -> Step {
    frame.on_list = false;
    frame.searching = false;
    frame.from_list = true;
    frame.at = position(page);
    Step::Open(page)
}

pub(crate) fn key(frame: &mut Frame, current: PageId, key: Key, size: (usize, usize)) -> Step {
    if let Key::Click { col, row } = key
        && let Some(page) = clicked(frame, current, size, col, row)
    {
        return open(frame, page);
    }
    if frame.searching {
        match key {
            Key::Escape => {
                frame.searching = false;
                frame.query = Editor::default();
            }
            Key::Up => step(frame, false),
            Key::Down => step(frame, true),
            Key::Enter => {
                if matches(&frame.query.text()).contains(&frame.at) {
                    return open(frame, PAGES[frame.at].0);
                }
            }
            Key::Paste(text) => frame.query.insert(text.trim()),
            key => {
                frame.query.edit(key);
                let shown = matches(&frame.query.text());
                if let Some(first) = shown.first()
                    && !shown.contains(&frame.at)
                {
                    frame.at = *first;
                }
            }
        }
        return Step::Stay;
    }
    match key {
        Key::Char('/') => {
            frame.on_list = true;
            frame.searching = true;
            Step::Stay
        }
        Key::Tab => {
            frame.on_list = !frame.on_list;
            frame.at = position(current);
            Step::Stay
        }
        Key::Up if frame.on_list => {
            step(frame, false);
            Step::Stay
        }
        Key::Down if frame.on_list => {
            step(frame, true);
            Step::Stay
        }
        Key::Enter if frame.on_list => open(frame, PAGES[frame.at].0),
        Key::Escape if frame.on_list => Step::Close,
        Key::Escape if !split(size) && frame.from_list => {
            frame.on_list = true;
            frame.at = position(current);
            Step::Stay
        }
        key if frame.on_list => match key {
            Key::Click { .. } => Step::Pass(key),
            _ => Step::Stay,
        },
        key => Step::Pass(key),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shown(frame: &Frame, size: (usize, usize)) -> String {
        let content = Content {
            title: "Workspace",
            body: vec![Body::Setting(
                "Sandbox".into(),
                "Isolate commands from the host.".into(),
                "[✓]".into(),
                true,
            )],
            hint: "esc back",
            scroll: 0,
        };
        panel(frame, PageId::Workspace, content, size)
            .0
            .lines
            .iter()
            .map(|line| line.text.trim_end().to_owned())
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn a_wide_terminal_shows_the_page_list_beside_the_page_and_a_narrow_one_lists_first() {
        let wide = shown(&Frame::default(), (140, 42));
        assert!(wide.contains("Search settings") && wide.contains("App & diagnostics"));
        assert!(wide.contains("Isolate commands from the host.") && wide.contains("[✓]"));
        let narrow = shown(&listed(PageId::Workspace), (80, 24));
        assert!(narrow.contains("› Workspace") && !narrow.contains("Isolate commands"));
        let page = shown(&Frame::default(), (80, 24));
        assert!(page.contains("Isolate commands") && !page.contains("Search settings"));
    }

    #[test]
    fn search_opens_the_matching_page_and_escape_goes_back_to_the_list_at_80_columns() {
        let size = (80, 24);
        let mut frame = listed(PageId::Workspace);
        assert!(matches!(
            key(&mut frame, PageId::Workspace, Key::Char('/'), size),
            Step::Stay
        ));
        for ch in "plugins".chars() {
            key(&mut frame, PageId::Workspace, Key::Char(ch), size);
        }
        assert!(matches!(
            key(&mut frame, PageId::Workspace, Key::Enter, size),
            Step::Open(PageId::Integrations)
        ));
        assert!(matches!(
            key(&mut frame, PageId::Integrations, Key::Escape, size),
            Step::Stay
        ));
        assert!(frame.on_list);
        assert!(matches!(
            key(&mut frame, PageId::Integrations, Key::Escape, size),
            Step::Close
        ));
    }
}
