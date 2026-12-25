#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Kind {
    Context,
    Added,
    Removed,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Cell<'a> {
    pub number: u64,
    pub kind: Kind,
    pub text: &'a str,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Row<'a> {
    Hunk(&'a str),
    Line {
        old: Option<Cell<'a>>,
        new: Option<Cell<'a>>,
    },
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Patch<'a> {
    pub unified: Vec<Row<'a>>,
    pub split: Vec<Row<'a>>,
}

struct Range {
    next: u64,
    remaining: u64,
}

impl Range {
    fn parse(input: &str) -> Option<Self> {
        fn decimal(input: &str) -> Option<u64> {
            if input.is_empty() || !input.bytes().all(|byte| byte.is_ascii_digit()) {
                return None;
            }
            input.parse::<u64>().ok().filter(|value| *value < (1 << 53))
        }
        let (start, count) = input.split_once(',').unwrap_or((input, "1"));
        Some(Self {
            next: decimal(start)?,
            remaining: decimal(count)?,
        })
    }

    fn take_line<'a>(&mut self, kind: Kind, text: &'a str) -> Option<Cell<'a>> {
        self.remaining = self.remaining.checked_sub(1)?;
        let number = self.next;
        self.next += 1;
        Some(Cell { number, kind, text })
    }
}

fn flush<'a>(rows: &mut Vec<Row<'a>>, old: &mut Vec<Cell<'a>>, new: &mut Vec<Cell<'a>>) {
    let length = old.len().max(new.len());
    let mut old = old.drain(..);
    let mut new = new.drain(..);
    rows.extend((0..length).map(|_| Row::Line {
        old: old.next(),
        new: new.next(),
    }));
}

pub(crate) fn parse(input: &str) -> Option<Patch<'_>> {
    let mut patch = Patch {
        unified: Vec::new(),
        split: Vec::new(),
    };
    let mut old_changes = Vec::new();
    let mut new_changes = Vec::new();
    let mut ranges: Option<(Range, Range)> = None;
    for line in input.lines() {
        let complete = ranges
            .as_ref()
            .is_none_or(|(old, new)| old.remaining == 0 && new.remaining == 0);
        if line.starts_with("@@") {
            if !complete {
                return None;
            }
            let (old, rest) = line.strip_prefix("@@ -")?.split_once(" +")?;
            let (new, _) = rest.split_once(" @@")?;
            ranges = Some((Range::parse(old)?, Range::parse(new)?));
            flush(&mut patch.split, &mut old_changes, &mut new_changes);
            patch.unified.push(Row::Hunk(line));
            patch.split.push(Row::Hunk(line));
            continue;
        }
        if line.starts_with("diff --git ")
            || line.starts_with("index ")
            || complete
                && (line.starts_with("--- ")
                    || line.starts_with("+++ ")
                    || line.starts_with("Index: ")
                    || line.starts_with("==="))
        {
            if !complete {
                return None;
            }
            flush(&mut patch.split, &mut old_changes, &mut new_changes);
            ranges = None;
            continue;
        }
        let Some((old, new)) = &mut ranges else {
            continue;
        };
        if line == "\\ No newline at end of file" {
            continue;
        }
        let row = match line.as_bytes().first() {
            Some(b' ') => {
                let row = Row::Line {
                    old: Some(old.take_line(Kind::Context, &line[1..])?),
                    new: Some(new.take_line(Kind::Context, &line[1..])?),
                };
                flush(&mut patch.split, &mut old_changes, &mut new_changes);
                patch.split.push(row);
                row
            }
            Some(b'-') => {
                let cell = old.take_line(Kind::Removed, &line[1..])?;
                old_changes.push(cell);
                Row::Line {
                    old: Some(cell),
                    new: None,
                }
            }
            Some(b'+') => {
                let cell = new.take_line(Kind::Added, &line[1..])?;
                new_changes.push(cell);
                Row::Line {
                    old: None,
                    new: Some(cell),
                }
            }
            _ => return None,
        };
        patch.unified.push(row);
    }
    let (old, new) = ranges?;
    if old.remaining != 0 || new.remaining != 0 {
        return None;
    }
    flush(&mut patch.split, &mut old_changes, &mut new_changes);
    Some(patch)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patches_of_one_file_joined_in_order_keep_every_changed_line() {
        let rule = "===================================================================";
        let joined = format!(
            "Index: CHANGELOG.md\n{rule}\n--- CHANGELOG.md\n+++ CHANGELOG.md\n@@ -0,0 +1,1 @@\n+first entry\nIndex: CHANGELOG.md\n{rule}\n--- CHANGELOG.md\n+++ CHANGELOG.md\n@@ -1,1 +1,2 @@\n first entry\n+second entry\n"
        );
        let patch = parse(&joined).expect("joined patches keep their numbered view");
        let added = patch
            .unified
            .iter()
            .filter_map(|row| match row {
                Row::Line {
                    new: Some(cell), ..
                } if cell.kind == Kind::Added => Some((cell.number, cell.text)),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(added, [(1, "first entry"), (2, "second entry")]);
    }

    #[test]
    fn captured_patch_projects_numbered_split_and_unified_rows_and_keeps_fallbacks() {
        let fixture: serde_json::Value = serde_json::from_str(include_str!(
            "../../tests/fixtures/context-captured-patches.json"
        ))
        .unwrap();
        let context = |number, text| {
            Some(Cell {
                number,
                text,
                kind: Kind::Context,
            })
        };
        let removed = |number, text| {
            Some(Cell {
                number,
                text,
                kind: Kind::Removed,
            })
        };
        let added = |number, text| {
            Some(Cell {
                number,
                text,
                kind: Kind::Added,
            })
        };
        let line = |old, new| Row::Line { old, new };
        let hunk = Row::Hunk("@@ -2,4 +2,3 @@ section");
        let patch = parse(fixture["replacement"].as_str().unwrap()).unwrap();
        assert_eq!(
            patch.unified,
            [
                hunk,
                line(context(2, "keep"), context(2, "keep")),
                line(removed(3, "old one"), None),
                line(removed(4, "old two"), None),
                line(None, added(3, "new one")),
                line(context(5, "keep tail"), context(4, "keep tail")),
            ]
        );
        assert_eq!(
            patch.split,
            [
                hunk,
                line(context(2, "keep"), context(2, "keep")),
                line(removed(3, "old one"), added(3, "new one")),
                line(removed(4, "old two"), None),
                line(context(5, "keep tail"), context(4, "keep tail")),
            ]
        );
        let multiple = parse(fixture["multiple"].as_str().unwrap()).unwrap();
        assert_eq!(
            multiple.split,
            [
                Row::Hunk("@@ -0,0 +1,2 @@"),
                line(None, added(1, "first")),
                line(None, added(2, "second")),
                Row::Hunk("@@ -10 +20 @@"),
                line(removed(10, "old"), added(20, "new")),
            ]
        );
        for invalid in fixture["fallbacks"].as_array().unwrap() {
            assert_eq!(parse(invalid.as_str().unwrap()), None);
        }
        assert_eq!(parse("@@ -1,0 +1 @@\n+first\n+extra"), None);
    }

    #[test]
    fn captured_patch_automatic_layout_uses_the_patch_container_width() {
        use crate::presentation::DiffView;

        assert!(!DiffView::Auto.uses_split(767.));
        assert!(DiffView::Auto.uses_split(768.));
        assert!(DiffView::Split.uses_split(296.));
        assert!(!DiffView::Unified.uses_split(1200.));
    }
}
