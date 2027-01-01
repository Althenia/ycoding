use super::selection_fixture;
use ring::digest::{SHA256, digest};
use std::{fmt::Write, ops::Range};

// The original panels use one scalar per cell. The expected side is derived only
// from those panels and the handoff, never from the current renderer or its App.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Cell<'a>(char, &'a str);
type Row<'a> = Vec<Cell<'a>>;
const DESK: Cell<'static> = Cell(' ', "-/0d0e13");
const BAR: Cell<'static> = Cell(' ', "-/121319");
const SHEET: Cell<'static> = Cell(' ', "-/181922");

fn decode(panel: &str) -> Vec<Row<'_>> {
    let mut lines = panel.lines();
    let size = lines.next().unwrap().strip_prefix("panel 0 0 ").unwrap();
    let (w, h) = size.split_once(' ').unwrap();
    let width: usize = w.parse().unwrap();
    let rows = (0..h.parse::<usize>().unwrap())
        .map(|_| {
            let text = lines.next().unwrap().strip_prefix('|').unwrap();
            let mut chars = text.chars();
            let mut row = Vec::new();
            for run in lines
                .next()
                .unwrap()
                .strip_prefix('~')
                .unwrap()
                .split_whitespace()
            {
                let (n, style) = run.split_once(':').unwrap();
                for _ in 0..n.parse::<usize>().unwrap() {
                    let ch = chars.next().unwrap_or(' ');
                    assert_eq!(style.starts_with('-'), ch == ' ', "{text}");
                    row.push(Cell(ch, style));
                }
            }
            assert_eq!(row.len(), width, "{text}");
            assert!(chars.next().is_none());
            row
        })
        .collect();
    assert!(lines.next().is_none());
    rows
}

fn text(row: &[Cell<'_>]) -> String {
    row.iter().map(|cell| cell.0).collect()
}

fn put(row: &mut [Cell<'_>], col: usize, value: &str, style: &'static str) {
    for (x, ch) in value.chars().enumerate() {
        if ch != ' ' {
            row[col + x] = Cell(ch, style);
        }
    }
}

fn center(row: &mut [Cell<'_>], value: &str, style: &'static str) {
    let x = (row.len() - value.chars().count()) / 2;
    put(row, x, value, style);
}

fn status(
    rows: &mut [Row<'_>],
    name: &str,
    index: usize,
    margin: usize,
    dim: bool,
    running: Option<&str>,
) {
    let h = rows.len();
    let w = rows[0].len();
    let bg = if dim { Cell(' ', "-/07080a") } else { BAR };
    for row in &mut rows[h - 3..] {
        row[index..].fill(bg);
    }
    let row = &mut rows[h - 3];
    let start = index + margin;
    let default_agent = name.starts_with("workspaces-")
        || name.starts_with("screen-usage-")
        || name.starts_with("home-slash-");
    let agent = if default_agent {
        "Default agent"
    } else {
        "Build"
    };
    let permission =
        if name.starts_with("landing-auto-") || name.starts_with("screen-session-auto-") {
            "Approval: Auto"
        } else if name.starts_with("screen-session-mixed-") {
            "Approval: Mixed"
        } else {
            "Approval: Always Ask"
        };
    put(
        row,
        start,
        agent,
        if default_agent {
            "b4b6c7/121319b"
        } else if dim {
            "646467/07080ab"
        } else {
            "f2f2fa/121319b"
        },
    );
    let gap = if running.is_some() && w == 80 { 1 } else { 3 };
    let mode = start + agent.len() + gap;
    put(
        row,
        mode,
        permission,
        if dim {
            "694a42/07080a"
        } else {
            "ffb4a1/121319"
        },
    );
    let access = mode + permission.len() + gap;
    put(
        row,
        access,
        "Sandboxed",
        if dim {
            "4a4b52/07080a"
        } else {
            "b4b6c7/121319"
        },
    );
    if let Some(count) = running {
        let agents = access + "Sandboxed".len() + gap;
        let label = format!("⌘ {count} subagents");
        let shells = agents + label.chars().count() + gap;
        let (blue, mint) = if dim {
            ("405160/07080a", "2f5d4e/07080a")
        } else {
            ("9cc5e8/121319", "73e3bd/121319")
        };
        put(row, agents, &label, blue);
        put(row, shells, &format!(">_ {count} shells"), mint);
    }
    put(
        row,
        w - margin - 7,
        "F1 Keys",
        if dim {
            "646467/07080ab"
        } else {
            "f2f2fa/121319b"
        },
    );
}

fn heading(rows: &mut [Row<'_>], index: usize, margin: usize, home: bool) {
    let line = &mut rows[1];
    let end = line.len() - margin;
    let finder = end - if line.len() >= 110 { 15 } else { 8 };
    let x = index + margin;
    let old = text(line);
    let empty = line[x - 1];
    if home {
        line.fill(DESK);
        put(line, x, "▚▞", "67d7a4/0d0e13b");
        put(line, x + 4, "YCoding", "73e3bd/0d0e13b");
        put(line, finder - 14, "Sessions ›", "9cc5e8/0d0e13");
        put(
            line,
            finder,
            if end < 108 {
                "F2  Menu"
            } else {
                "F2  All screens"
            },
            "b4b6c7/0d0e13b",
        );
        rows[0].fill(DESK);
        rows[2].fill(DESK);
        rows[2][x..end].fill(Cell('─', "2a2b36/0d0e13"));
        return;
    }
    if old.contains("F1  Keys") {
        line[finder - 12..finder].fill(empty);
        let controls = if old.contains("Panels ▾") {
            12
        } else if old.contains("Sessions ›") {
            27
        } else {
            0
        };
        line.copy_within(finder - 12 - controls..finder - 12, finder - controls);
        line[finder - 12 - controls..finder - controls].fill(empty);
    }
    if index > 0 {
        put(line, 9, "YCoding", "73e3bd/121319b");
        let stop = finder - 27;
        line.copy_within(x..stop - 4, x + 4);
        line[x..x + 4].fill(DESK);
        put(line, x, "│◂", "b4b6c7/0d0e13");
        if text(&rows[0]).contains("then:") {
            let line = &mut rows[1];
            line[x + 4..stop].fill(DESK);
            put(line, x + 4, "p…", "9899ac/0d0e13b");
            put(line, x + 7, "/", "2a2b36/0d0e13");
            put(line, x + 9, "…", "f2f2fa/0d0e13b");
            put(
                line,
                x + 12,
                "then: l Sessions · n New · Q Pending · q Exit ·…",
                "9cc5e8/0d0e13b",
            );
        }
    }
    rows[0][index..].fill(empty);
}

fn editor<'a>(rows: &mut [Row<'a>], old: &[Row<'a>], card: Range<usize>, top: usize, home: bool) {
    let w = rows[0].len();
    let old_row = old
        .iter()
        .position(|r| r.iter().any(|c| c.0 == '❯'))
        .expect("historical composer");
    let input = &old[old_row];
    let start = input.iter().position(|c| c.0 == '❯').unwrap() - 3;
    let x = card.start;
    let end = card.end;
    let width = card.len();
    let covered = input[start].1.ends_with("/111219");
    if covered {
        for row in &mut rows[top..top + 5] {
            row[x] = Cell('▌', "53a589/111219");
        }
        return;
    }
    let (erased_from, erased_to) = if w == 220 {
        (43, 168)
    } else {
        (x, end + usize::from(!home && w == 110))
    };
    for row in &mut rows[top..top + 5] {
        row[erased_from..erased_to].fill(DESK);
        row[card.clone()].fill(SHEET);
        row[x] = Cell('▌', "73e3bd/181922");
    }
    let old_end = input[start + 1..]
        .iter()
        .position(|c| !c.1.contains("/181922"))
        .map_or(w, |offset| start + 1 + offset);
    let copy_len = old_end
        .saturating_sub(start + 6)
        .min(width.saturating_sub(6));
    let prompt = &mut rows[top + 1];
    prompt[x + 1..x + 1 + copy_len].copy_from_slice(&input[start + 1..start + 1 + copy_len]);
    if input.iter().any(|c| c.0 == '↵') {
        put(prompt, end - 4, "↵", "73e3bd/181922b");
    }
    if let Some(next) = old.get(old_row + 1)
        && next[start].0 == '▌'
        && next[start + 1..start + 1 + copy_len]
            .iter()
            .any(|c| c.0 != ' ')
    {
        rows[top + 2][x + 1..x + 1 + copy_len]
            .copy_from_slice(&next[start + 1..start + 1 + copy_len]);
    }
    let actions = &mut rows[top + 3];
    put(
        actions,
        x + 3,
        if width <= 62 {
            "+ Attach   ◉ Voice   Meetings"
        } else {
            "+ Attach   ◉ Voice   ⋯ Tools   Meetings"
        },
        "b4b6c7/181922",
    );
    if home {
        put(actions, end - 10, "Model ▾", "b4b6c7/181922b");
    } else {
        let label = if width == 65 {
            "Test Model ▾"
        } else {
            "test/Test Model ▾"
        };
        let at = end - 3 - label.chars().count();
        put(actions, at - 2, "ϟ", "9899ac/181922b");
        put(actions, at, label, "f2f2fa/181922b");
    }
}

fn popup<'a>(rows: &mut [Row<'a>], old: &[Row<'a>], card: Range<usize>, top: usize) {
    let source = old
        .iter()
        .filter(|row| row.iter().any(|c| c.0 == '┃'))
        .collect::<Vec<_>>();
    if source.is_empty() {
        return;
    }
    let n = source.len();
    let start = source[0].iter().position(|c| c.0 == '┃').unwrap();
    let end = source[0].iter().rposition(|c| c.0 == '┃').unwrap() + 1;
    let width = end - start;
    let new = card.len();
    for (i, orig) in source.iter().enumerate() {
        let src = &orig[start..end];
        let row = &mut rows[top - n - 1 + i][card.clone()];
        if width == new {
            row.copy_from_slice(src);
            continue;
        }
        row.fill(src[1]);
        row[0] = src[0];
        row[new - 1] = src[width - 1];
        if i == 0 {
            row[..14].copy_from_slice(&src[..14]);
            row[new - 11..].copy_from_slice(&src[width - 11..]);
        } else if i == 1 || i == n - 2 {
            row[1..new - 1].fill(src[1]);
        } else if i == n - 1 || n == 5 {
            row[..49].copy_from_slice(&src[..49]);
        } else {
            let before = if width == 94 { 23 } else { 26 };
            let after = if new == 110 { 27 } else { 26 };
            row[..before].copy_from_slice(&src[..before]);
            let end = src[..width - 1].iter().rposition(|c| c.0 != ' ').unwrap() + 1;
            assert!(end > before);
            row[after..after + end - before].copy_from_slice(&src[before..end]);
        }
    }
}

fn prompt(rows: &mut [Row<'_>], end: usize, byline: Option<(&str, &str)>, body: &[&str]) {
    let first = rows.len() - body.len();
    assert_eq!(byline.is_some(), first > 0);
    for row in rows.iter_mut() {
        row[2..end].fill(Cell(' ', "-/151a24"));
        row[2] = Cell('▏', "85b3de/151a24");
    }
    if let Some((time, receipt)) = byline {
        let label = &mut rows[0];
        put(label, 3, "♙", "a1ccf6/151a24");
        put(label, 5, "You", "a1ccf6/151a24b");
        put(label, 10, time, "a8b4c7/151a24");
        let ink = match receipt {
            "✓✓" => "a1ccf6/151a24",
            "✓" => "b4b6c7/151a24",
            _ => panic!("unexpected reference receipt {receipt:?}"),
        };
        put(label, 17, receipt, ink);
    }
    put(&mut rows[first], 3, "·", "697b91/151a24b");
    for (row, line) in rows[first..].iter_mut().zip(body) {
        put(row, 5, line, "f2f5fc/151a24");
    }
}

fn reply(row: &mut Row<'_>, time: &str) {
    put(row, 2, "✦  YCoding", "73e3bd/0d0e13b");
    put(row, 15, "build", "9899ac/0d0e13");
    put(row, 22, time, "9899ac/0d0e13");
}

fn transcript(rows: &mut [Row<'_>], name: &str) {
    let width = rows[0].len();
    let scrollbar = name.starts_with("scrollbar");
    let pane_end = width - if scrollbar { 5 } else { 2 };
    let text_width = pane_end - 2 - 6;
    let case = name.rsplit_once('-').unwrap().0;
    let (top, mut end) = match (width, rows.len()) {
        (110, 50) => (5, 39),
        (80, 24) => (4, 15),
        size => panic!("no transcript reference for {size:?}"),
    };
    let bar: Vec<Cell<'_>> = if scrollbar {
        rows[top..end].iter().map(|row| row[width - 4]).collect()
    } else {
        Vec::new()
    };
    if case.starts_with("find") && case != "find-close" {
        end = rows.len() - 10;
        let search = &mut rows[end];
        assert!(text(search).trim_start().starts_with("Find "));
        if width == 110 {
            let status = search
                .windows(3)
                .rposition(|cells| cells[..2] == [DESK; 2] && cells[2].0 != ' ')
                .expect("right-aligned Find status and hints");
            search[status..].rotate_left(1);
        }
    }
    let answer_rows = match (case, width) {
        ("find" | "find-query", _)
        | ("find-next" | "find-previous" | "find-close" | "find-none", 110)
        | (
            "first" | "last" | "last-user" | "scrollbar" | "scrollbar-first" | "stash-selected"
            | "stash-pop" | "stash-prompt",
            _,
        ) => top..end,
        ("chat", 110) => 12..14,
        ("history", 110) => 13..15,
        ("chat" | "history", 80) => 6..9,
        ("tools", 110) => 23..24,
        ("tools", 80) => 6..7,
        ("reasoning", 110) => 18..19,
        ("reasoning-hidden", 110) => 14..15,
        ("reasoning", 80) => 12..13,
        ("reasoning-hidden", 80) => 11..12,
        ("edges", 110) => 23..30,
        ("edges-hidden", 110) => 18..25,
        ("edges" | "edges-hidden", 80) => 4..10,
        ("markdown" | "blocks" | "data", 110) => 12..end,
        ("code", 110) => 11..end,
        ("markdown" | "blocks" | "code" | "data", 80) => top..end,
        ("exploring", 110) => 14..15,
        ("ungrouped", 110) => 16..17,
        ("exploring", 80)
        | (
            "expanded" | "collapsed" | "editing" | "running" | "provider" | "notices" | "renderers",
            _,
        ) => 0..0,
        _ => panic!("unknown transcript panel {name}"),
    };
    let stamp = if scrollbar {
        width - 10..width - 5
    } else {
        width - 8..width - 3
    };
    let receipt_col = if scrollbar { width - 8 } else { width - 5 };
    for (y, row) in rows.iter_mut().enumerate().take(end).skip(top) {
        let byline = row[2].0 == '✦';
        let continuation = row[2].0 == ' ' && text(&row[stamp.clone()]) == "00:00";
        if byline || continuation {
            row[stamp.clone()].fill(DESK);
        }
        if byline {
            reply(row, "00:00");
        }
        if answer_rows.contains(&y) || continuation {
            for cell in row {
                if cell.1 == "f2f2fa/0d0e13" {
                    cell.1 = "d2d4e1/0d0e13";
                }
            }
        }
    }
    for y in (top..end).rev() {
        if rows[y][2].0 != '▰' {
            continue;
        }
        let first = y + if width == 110 { 2 } else { 1 };
        let receipt = (first..end)
            .find(|&i| rows[i][receipt_col].0 == '✓')
            .expect("receipt below the reference prompt");
        let mark = text(&rows[receipt][..pane_end]);
        let time = text(&rows[y][stamp.clone()]);
        let lines = rows[first..receipt]
            .iter()
            .map(|row| text(&row[5..pane_end]))
            .collect::<Vec<_>>();
        let mut body = lines.iter().map(|line| line.trim_end()).collect::<Vec<_>>();
        let wrapped;
        if let [line, next, ..] = &mut body[..]
            && line.chars().count() > text_width
        {
            let (prefix, word) = line.rsplit_once(' ').unwrap();
            wrapped = format!("{word} {next}");
            *line = prefix;
            *next = &wrapped;
        }
        prompt(
            &mut rows[y..receipt],
            pane_end,
            Some((&time, mark.trim())),
            &body,
        );
        rows[receipt..end].rotate_left(1);
        rows[end - 1].fill(DESK);
    }
    match (case, width) {
        ("find" | "find-none", 110) => {
            rows[top..end].rotate_right(2);
            put(&mut rows[top], 5, "Answer 4 line 4", "d2d4e1/0d0e13");
        }
        ("find-query" | "find-next" | "find-previous" | "find-close", 110) => {
            reply(&mut rows[38], "00:00");
        }
        ("first" | "scrollbar-first", 110) => {
            for row in &mut rows[37..39] {
                row[2..pane_end].fill(Cell(' ', "-/151a24"));
                row[2] = Cell('▏', "85b3de/151a24");
            }
            put(&mut rows[37], 3, "♙", "a1ccf6/151a24");
            put(&mut rows[37], 5, "You", "a1ccf6/151a24b");
            put(&mut rows[37], 10, "00:00", "a8b4c7/151a24");
            put(&mut rows[37], 17, "✓✓", "a1ccf6/151a24");
        }
        ("first", 80) => {
            put(&mut rows[14], 5, "Answer 1 line 4", "d2d4e1/0d0e13");
        }
        ("last" | "scrollbar" | "stash-selected" | "stash-pop" | "stash-prompt", 110) => {
            rows[top..end].rotate_right(2);
            rows[6] = rows[22].clone();
        }
        ("last-user", 110) => {
            assert_eq!(text(&rows[6][5..pane_end]).trim_end(), "Question 6");
            assert_eq!(rows[7][receipt_col].0, '✓');
            rows[5][2..pane_end].fill(Cell(' ', "-/151a24"));
            rows[5][2] = Cell('▏', "85b3de/151a24");
            prompt(&mut rows[6..7], pane_end, None, &["Question 6"]);
            rows[7..end].rotate_left(1);
            rows[end - 1].fill(DESK);
        }
        ("last-user", 80) => {
            assert_eq!(text(&rows[4][5..pane_end]).trim_end(), "Question 6");
            assert_eq!(rows[5][receipt_col].0, '✓');
            prompt(&mut rows[4..5], pane_end, None, &["Question 6"]);
            rows[5..end].rotate_left(1);
            rows[end - 1].fill(DESK);
        }
        ("chat" | "history" | "notices", 80) => {
            rows[top..end].rotate_right(1);
            if case != "notices" {
                prompt(
                    &mut rows[top..top + 1],
                    pane_end,
                    None,
                    &["Summarise the cache work in the provider layer"],
                );
            }
        }
        ("code", 110) => prompt(
            &mut rows[5..8],
            pane_end,
            Some(("00:00", "✓✓")),
            &["Show the loaders"],
        ),
        ("renderers", 110) => prompt(&mut rows[5..6], pane_end, None, &["Ask and run"]),
        ("collapsed", 80) => prompt(&mut rows[4..5], pane_end, None, &["Change usage"]),
        _ => {}
    }
    if scrollbar {
        for (row, cell) in rows[top..end].iter_mut().zip(bar) {
            row[width - 4] = cell;
        }
    }
}

fn messages<'a>(rows: &mut [Row<'a>], old: &[Row<'a>], name: &str) {
    let end = match name {
        "commands-copy-last-110x50"
        | "commands-refresh-providers-110x50"
        | "history-copy-110x50"
        | "history-daybreak-bad-110x50" => rows[0].len() - 2,
        _ => 107,
    };
    for row in &mut rows[5..39] {
        row.fill(DESK);
    }
    if name.starts_with("commands-") {
        rows[6].clone_from(&old[21]);
        for (y, question, answer) in [(8, 5, 21), (24, 6, 38)] {
            prompt(
                &mut rows[y..y + 3],
                end,
                Some(("00:00", "✓✓")),
                &[&format!("Question {question}")],
            );
            reply(&mut rows[y + 4], "00:00");
            for i in 0..4 {
                put(
                    &mut rows[y + 6 + 2 * i],
                    5,
                    &format!("Answer {question} line {}", i + 1),
                    "d2d4e1/0d0e13",
                );
            }
            rows[y + 14].clone_from(&old[answer]);
        }
    } else {
        prompt(
            &mut rows[5..9],
            end,
            Some(("22:13", "✓✓")),
            &["Plan the rail", "with sections"],
        );
        reply(&mut rows[10], "22:13");
        put(&mut rows[12], 5, "Done", "d2d4e1/0d0e13");
        rows[14].clone_from(&old[15]);
        prompt(
            &mut rows[16..19],
            end,
            Some(("23:13", "✓✓")),
            &["Now ship it"],
        );
    }
    for y in 5..10 {
        rows[y][48..108].copy_from_slice(&old[y][48..108]);
    }
}

fn landscape(width: usize, dots: &str) -> &'static str {
    // SHA-256 of the handoff appendix's phase-zero dots after Braille packing,
    // one glyph plus its panel style and LF per visible cell, including controls.
    match (width, dots.lines().count()) {
        (25, 175) => "caf4d8f0b75fe066874352e40a3a77ed4e150168345d0585d64a0e1f9ac75a8b",
        (26, 182) => "4ddc1a2aff4c7e920b42e6ef70d3e977132fb9b335680a4ca064934262e90112",
        (28, 196) => "67f8805dbfa20f24f1096216f0c9a847a2411a11482afdba87d754886cf271e4",
        (30, 210) => "80e7bdd56074b606e184ac04b419f77a158d3eb19515f5345cd9882c37d4d3a9",
        (37, 296) => "7dc5a949605e9ff44c41b6c82309a50c47978cfb7f074a32ab48d0469c90ba5f",
        (39, 312) => "753b70059289b6eb493886eed9e0052aa0c78b1249094d9fd74c7b8c8c048d89",
        (106, 1378) => "f75d3ad0babb4cd19cc8cb6980aae4d8cc3da1848b81cb341c75d4b604e599a6",
        (106, 1258) => "63b19c6300c618291165c5b5fa7d9823cb441e9d0e3f4051c8404665d20d63fe",
        (106, 318) => "49e48a1ca45bec26927d200a3b4e8dd05eb1daafe25b99def00d1409533f992c",
        (106, 1272) => "6c4e43d7ffae57c0f544437aeb148e9392fff6a8019a1cef4ec90e3dbcaccb41",
        (110, 1430) => "e25d00c2a988151b3907b898e4b7438a822c0cca51b21e684a41a97c78754857",
        (110, 330) => "7db8b9c1be4ca7617f222a97bfeeb6dacf9daf4fdf9c7f38518312d7a4e76fe7",
        (106, 986) => "efbee86b8900c420fded43fb718323e9f30841a2720343c63688e2fffb4a6aff",
        size => panic!("no landscape reference for {size:?}"),
    }
}

pub(crate) fn check(name: &str, actual: &str) -> Option<String> {
    let fixture = selection_fixture(&format!("{name}.panel"));
    let old = decode(&fixture);
    let mut rows = old.clone();
    let (w, h) = (old[0].len(), old.len());
    let transcript_panel = name.strip_prefix("transcript-").or_else(|| {
        name.strip_prefix("commands-").filter(|panel| {
            panel.starts_with("find-")
                || panel.starts_with("first-")
                || panel.starts_with("last-")
                || panel.starts_with("scrollbar-")
                || panel.starts_with("stash-")
        })
    });
    let home = name.starts_with("landing-") || name.starts_with("home-slash-");
    let index = match (home, w, h) {
        (false, 120 | 125, 40) => 25,
        (false, 130, 40) => 26,
        (false, 140, 40) => 28,
        (false, 150, 40) => 30,
        (false, 189, 69) => 37,
        (false, 220, 69) => 39,
        _ => 0,
    };
    let margin = if w > 110 { 4 } else { 2 };
    let mut art = None;
    let rename = name == "sessions-dialog-rename-110x50";
    if rename {
        // Reflow the covered Home beneath the original 98 by 12 rename panel.
        art = Some((2..108, 10..23));
        for row in &mut rows[10..19] {
            row.fill(Cell(' ', "-/050608"));
        }
        for row in &mut rows[28..31] {
            row[2..6].fill(Cell(' ', "-/0a0a0e"));
            row[104..108].fill(Cell(' ', "-/0a0a0e"));
            row[2] = Cell('▌', "2f5d4e/0a0a0e");
        }
        put(&mut rows[29], 5, "❯", "2f5d4e/0a0a0eb");
        put(&mut rows[29], 104, "↵", "2f5d4e/0a0a0eb");
        for row in &mut rows[31..33] {
            row[2..108].fill(Cell(' ', "-/0a0a0e"));
            row[2] = Cell('▌', "2f5d4e/0a0a0e");
        }
        put(
            &mut rows[31],
            5,
            "+ Attach   ◉ Voice   ⋯ Tools   Meetings",
            "4a4b52/0a0a0e",
        );
        put(&mut rows[31], 98, "Model ▾", "4a4b52/0a0a0eb");
        for y in 33..=38 {
            rows[y + 1].clone_from(&old[y]);
        }
        rows[33].fill(Cell(' ', "-/050608"));
    } else if name == "screen-usage-overview-110x40" {
        put(&mut rows[5], 5, "enter", "f2f2fa/0d0e13b");
        put(&mut rows[5], 11, "Features", "b4b6c7/0d0e13");
        put(&mut rows[5], 22, "unavailable", "ffb4a1/0d0e13");
    } else if home {
        for row in &mut rows[..h - 3] {
            row.fill(DESK);
        }
        let (card, y, sky, recents) = match w {
            80 => (2..78, 12, 5..9, 17),
            110 => (2..108, 28, 10..23, 34),
            140 => (15..125, 23, 5..18, 29),
            _ => panic!("missing landing reference: {w}"),
        };
        let popup_start = if name.starts_with("landing-") {
            y
        } else if name.contains("none") {
            22
        } else {
            match w {
                80 => 5,
                110 => 13,
                _ => 8,
            }
        };
        if sky.start < popup_start {
            art = Some((card.clone(), sky.start..sky.end.min(popup_start)));
        }
        if name.starts_with("landing-") {
            center(&mut rows[y - 4], "Start a conversation", "f2f2fa/0d0e13b");
            center(
                &mut rows[y - 2],
                "palette-keyboard  /  main",
                "9899ac/0d0e13",
            );
            center(
                &mut rows[recents],
                "Loading recent Sessions…",
                "9899ac/0d0e13",
            );
        } else {
            center(&mut rows[recents], "Session library →", "9cc5e8/0d0e13");
        }
        if name.starts_with("landing-model-warning-") {
            for y in 3..12 {
                rows[y][48..108].copy_from_slice(&old[y][48..108]);
            }
        }
        editor(&mut rows, &old, card.clone(), y, true);
        popup(&mut rows, &old, card, y);
    } else if text(&old[1]).contains("Palette keyboard") {
        if index > 0 {
            let height = if h == 69 { 8 } else { 7 };
            art = Some((0..index, 3..3 + height));
            if h == 69 {
                for y in 11..h - 6 {
                    rows[y][..index].copy_from_slice(&old[y + 2][..index]);
                }
            }
            put(&mut rows[17 + height], index - 4, "T", "9cc5e8/121319");
        }
        if text(&old[4]).contains("│ CHANGES") {
            let tab = if w <= 120 { "Diff" } else { "Changes" };
            let at = old[5]
                .iter()
                .position(|cell| cell.1 == "9cc5e8/181922b")
                .expect("selected rail tab");
            assert_eq!(text(&old[5][at..at + tab.len()]), tab);
            put(&mut rows[5], at, tab, "73e3bd/181922b");
        }
        let card = match (w, h) {
            (80, 24) => 2..78,
            (220, 69) => 53..158,
            (110, 50) => 2..107,
            _ => {
                let end = old[h - 8].iter().position(|c| c.0 == '↵').unwrap() + 4;
                index + margin..end
            }
        };
        if name.starts_with("actions-subagents-") && w == 110 {
            for row in &mut rows[4..h - 9] {
                row[107] = DESK;
            }
        }
        if transcript_panel.is_none()
            && (name.starts_with("history-") || name.starts_with("commands-"))
        {
            messages(&mut rows, &old, name);
        }
        editor(&mut rows, &old, card.clone(), h - 9, false);
        if transcript_panel.is_none() {
            popup(&mut rows, &old, card, h - 9);
        }
        if name.starts_with("slash-") && w == 110 {
            for row in &mut rows[4..h - 9] {
                row[107] = DESK;
            }
        }
    }
    heading(&mut rows, index, margin, home);
    let running = if name.starts_with("actions-subagents-") {
        Some("0")
    } else if transcript_panel.is_some()
        || name.starts_with("commands-")
        || name.starts_with("history-")
        || name.starts_with("screen-session-")
        || name.starts_with("screen-rail-")
        || name.starts_with("slash-")
        || name.starts_with("actions-")
        || name.starts_with("services-keep-awake-")
        || name.starts_with("services-debug-")
        || text(&old[1]).contains("MCP servers")
        || name == "sessions-dialog-110x50"
    {
        Some("?")
    } else {
        None
    };
    if running.is_some() && text(&old[1]).contains("Palette keyboard") {
        let controls = if w <= 110 {
            "Panels ▾"
        } else {
            "Sessions ›"
        };
        let line = &mut rows[1];
        let header = text(line);
        let (before, _) = header.split_once(controls).expect("Chat pane controls");
        let team = before.chars().count() - 10;
        let end = team - 2;
        let used = before.trim_end().chars().count();
        if used > end {
            let suffix = if before.contains("then:") {
                0
            } else {
                assert!(before.trim_end().ends_with(" / Palette keyboard"));
                " / Palette keyboard".len()
            };
            line.copy_within(used - suffix..used, end - suffix);
            line[end - suffix - 1].0 = '…';
            line[end..used].fill(DESK);
        }
        put(line, team, "Team T", "73e3bd/0d0e13b");
    }
    if let Some(panel) = transcript_panel {
        transcript(&mut rows, panel);
        let status = text(&old[0]);
        if status.trim() == "provider error" {
            let heading = text(&rows[1]);
            let (left, _) = heading.split_once("Team T").unwrap();
            let x = left.chars().count() - 2 - status.trim().len();
            put(&mut rows[1], x, status.trim(), "ffb4a1/0d0e13b");
        }
    }
    status(
        &mut rows,
        name,
        index,
        margin,
        old[0][0].1 == "-/050608",
        running,
    );
    let observed = decode(actual);
    assert_eq!((observed[0].len(), observed.len()), (w, h), "{name}");
    let mut dots = String::new();
    let mut errors = Vec::new();
    for (y, (expected, line)) in rows.iter().zip(&observed).enumerate() {
        for (x, (want, got)) in expected.iter().zip(line).enumerate() {
            if art
                .as_ref()
                .is_some_and(|(cols, range)| cols.contains(&x) && range.contains(&y))
                && !(name.starts_with("landing-model-warning-") && (48..108).contains(&x) && y < 12)
                && !(rename && (6..104).contains(&x) && y >= 19)
            {
                writeln!(dots, "{}{}", got.0, got.1).unwrap();
            } else if want != got && errors.len() < 4 {
                let report = if errors.is_empty() {
                    format!("\nexpected |{}\n  actual |{}", text(expected), text(line))
                } else {
                    String::new()
                };
                errors.push(format!(
                    "{name} at ({x},{y}): expected {want:?}, got {got:?}{report}"
                ));
            }
        }
    }
    if let Some((cols, _)) = art {
        let hash = digest(&SHA256, dots.as_bytes());
        let expected = landscape(cols.len(), &dots);
        let got = hash.as_ref().iter().fold(String::new(), |mut s, b| {
            write!(s, "{b:02x}").unwrap();
            s
        });
        if got != expected {
            errors.push(format!("{name}: landscape {got}, expected {expected}"));
        }
    }
    (!errors.is_empty()).then(|| errors.join("\n"))
}
