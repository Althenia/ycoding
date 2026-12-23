mod page;

use crate::{
    project_form::scrollbar,
    projects::{
        Canvas, ERROR, INFO, Outcome, Project, QUIET, SELECTED, SUCCESS, TEXT, WARNING, read,
        truncate, wrap,
    },
    terminal::{Frame, Key, safe},
};
use futures_util::future::AbortHandle;
use serde_json::json;
use std::cell::{Cell, RefCell};
use ycoding_client::{
    Client, Scope,
    project::{Brief, Entry},
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Target {
    group: String,
    master: String,
    revision: u64,
    active: bool,
}

impl Target {
    fn of(project: &Project) -> Self {
        Self {
            group: project.id.clone(),
            master: project.master.session.clone(),
            revision: project.revision,
            active: project.active,
        }
    }

    pub(crate) async fn load(self, client: &Client) -> Result<Brief, String> {
        let result = read(
            client,
            "coordination.continuity",
            Scope::Machine,
            json!({"params":{"groupID":self.group}}),
        )
        .await?;
        Brief::parse(
            &result["data"],
            &self.group,
            &self.master,
            self.revision,
            self.active,
        )
        .map_err(str::to_owned)
    }
}

#[derive(Default)]
pub(crate) struct Home {
    target: Option<Target>,
    dirty: bool,
    request: Option<(u64, AbortHandle)>,
    result: Option<Result<Brief, String>>,
    selected: Option<Entry>,
    scroll: Cell<usize>,
    hits: RefCell<Vec<(usize, usize, usize, usize)>>,
}

impl Drop for Home {
    fn drop(&mut self) {
        self.cancel();
    }
}

impl Home {
    fn cancel(&mut self) {
        if let Some((_, job)) = self.request.take() {
            job.abort();
        }
    }

    pub(crate) fn refresh(&mut self, project: &Project) {
        if self
            .target
            .as_ref()
            .is_some_and(|old| *old != Target::of(project))
        {
            *self = Self::default();
        }
        self.cancel();
        self.dirty = true;
        self.hits.borrow_mut().clear();
    }

    pub(crate) fn start(
        &mut self,
        project: &Project,
        generation: &mut u64,
        spawn: impl FnOnce(u64, Target) -> AbortHandle,
    ) {
        if self.target.is_some() && !self.dirty {
            return;
        }
        self.dirty = false;
        let target = Target::of(project);
        *generation = generation.wrapping_add(1);
        self.request = Some((*generation, spawn(*generation, target.clone())));
        self.target = Some(target);
    }

    pub(crate) fn settle(&mut self, generation: u64, result: Result<Brief, String>) {
        if self
            .request
            .as_ref()
            .is_none_or(|(id, _)| *id != generation)
        {
            return;
        }
        self.request = None;
        self.result = Some(result);
        self.hits.borrow_mut().clear();
    }

    fn brief(&self) -> Option<&Brief> {
        self.result.as_ref()?.as_ref().ok()
    }

    fn persisted_outcome(project: &Project) -> Option<Entry> {
        project.outcome.as_deref().map(|outcome| Entry {
            text: outcome.to_owned(),
            session_id: None,
            detail: Some("Persisted project outcome (read-only metadata)".to_owned()),
        })
    }

    fn entries(&self, project: &Project) -> Vec<Entry> {
        project
            .inbox
            .iter()
            .cloned()
            .chain(Self::persisted_outcome(project))
            .chain(
                self.brief()
                    .into_iter()
                    .flat_map(|brief| &brief.sections)
                    .flat_map(|section| &section.entries)
                    .cloned(),
            )
            .collect()
    }

    fn cursor(&self, project: &Project) -> usize {
        self.selected
            .as_ref()
            .and_then(|selected| {
                self.entries(project)
                    .iter()
                    .position(|entry| entry == selected)
            })
            .map_or(0, |index| index + 1)
    }

    pub(crate) fn key(&mut self, key: &Key, project: &Project, failed: bool) -> Outcome {
        if failed {
            return Outcome::None;
        }
        let entries = self.entries(project);
        let cursor = self.cursor(project);
        let count = entries.len();
        let next = match key {
            Key::Enter => {
                if cursor == 0 && self.selected.is_some() {
                    self.selected = None;
                    return Outcome::None;
                }
                if cursor == 0 {
                    return Outcome::Open(project.master.session.clone());
                }
                return self
                    .selected
                    .as_ref()
                    .and_then(|entry| entry.session_id.clone())
                    .map_or(Outcome::None, Outcome::Open);
            }
            Key::Up | Key::Wheel { up: true, .. } => cursor.saturating_sub(1),
            Key::Down | Key::Wheel { up: false, .. } => (cursor + 1).min(count),
            Key::Home => 0,
            Key::End => count,
            Key::PageUp | Key::PageDown => {
                self.scroll.set(if *key == Key::PageUp {
                    self.scroll.get().saturating_sub(1)
                } else {
                    self.scroll.get().saturating_add(1)
                });
                return Outcome::None;
            }
            Key::Click { row, col } if *col >= 3 => {
                let Some(index) = self
                    .hits
                    .borrow()
                    .iter()
                    .find(|(y, from, to, _)| y == row && (*from..*to).contains(col))
                    .map(|(_, _, _, index)| *index)
                else {
                    return Outcome::None;
                };
                if index == cursor {
                    return self.key(&Key::Enter, project, failed);
                }
                index
            }
            _ => return Outcome::None,
        };
        self.selected = next
            .checked_sub(1)
            .and_then(|index| entries.get(index).cloned());
        self.scroll.set(0);
        Outcome::None
    }

    pub(crate) fn hint(&self, failed: bool) -> String {
        if failed {
            return "r retry · esc back".into();
        }
        let action = if self
            .selected
            .as_ref()
            .is_none_or(|entry| entry.session_id.is_some())
        {
            "enter open · "
        } else {
            ""
        };
        format!("↑↓ inspect · {action}m members · s settings · r refresh · esc back")
    }

    pub(crate) fn render(
        &self,
        mut canvas: Canvas,
        (width, height): (usize, usize),
        project: &Project,
        error: Option<&str>,
    ) -> Frame {
        self.hits.borrow_mut().clear();
        if width < 32 || height < 11 {
            canvas.text(1, 2, width, "Project home · esc back", INFO, true);
            canvas.text(1, 3, width, "Enlarge the terminal", QUIET, false);
            return canvas.frame(None);
        }
        let right = width - 5;
        let measure = width - 13;
        let title = format!(
            "Project home · {} · {}",
            if project.active { "active" } else { "paused" },
            safe(&project.name)
        );
        canvas.sheet(
            (3, 2, width - 6, height - 4),
            (&truncate(&title, width - 10), INFO),
        );
        let failed = error.is_some();
        let hint = if width < 72 && !failed {
            if self
                .selected
                .as_ref()
                .is_none_or(|entry| entry.session_id.is_some())
            {
                "↑↓ · enter open · esc back".into()
            } else {
                "↑↓ inspect · esc back".into()
            }
        } else {
            self.hint(failed)
        };
        canvas.text(
            3,
            height - 1,
            width - 1,
            &truncate(&hint, width - 4),
            QUIET,
            false,
        );
        let problem = error.or_else(|| self.result.as_ref()?.as_ref().err().map(String::as_str));
        if let Some(problem) = problem {
            canvas.text(
                5,
                3,
                right,
                &truncate(&format!("[r] Retry · {}", safe(problem)), width - 10),
                ERROR,
                true,
            );
            if failed {
                return canvas.frame(None);
            }
        } else if let Some(brief) = self.brief() {
            let label = if brief.truncated {
                "Outcome (partial)"
            } else {
                "Outcome"
            };
            canvas.text(
                5,
                3,
                right,
                &truncate(&format!("{label} · {}", safe(&brief.outcome)), width - 10),
                TEXT,
                true,
            );
        } else {
            canvas.text(5, 3, right, "Loading brief…", QUIET, false);
        }
        let next = if !project.inbox.is_empty() {
            "Review pending requests in the inbox."
        } else if let Some(brief) = self.brief() {
            &brief.next
        } else {
            "Open the Master conversation."
        };
        canvas.text(
            5,
            4,
            right,
            &truncate(&format!("Next · {next}"), width - 10),
            QUIET,
            false,
        );
        let cursor = self.cursor(project);
        let mut lines = Vec::new();
        let mut index = 0;
        let mut add = |lines: &mut Vec<_>, entry: &Entry| {
            let text = safe(&named(project, entry));
            let marker = if entry.session_id.is_some() {
                " ›"
            } else {
                ""
            };
            lines.push((
                Some(index),
                format!(
                    "{}{marker}",
                    truncate(&text, measure.saturating_sub(marker.chars().count()))
                ),
                TEXT,
            ));
            index += 1;
        };
        add(
            &mut lines,
            &Entry {
                text: format!("Master conversation · {}", project.master.title),
                session_id: Some(project.master.session.clone()),
                detail: None,
            },
        );
        lines.push((
            None,
            format!("Inbox · {}", project.inbox.len()),
            if project.inbox.is_empty() {
                QUIET
            } else {
                WARNING
            },
        ));
        for entry in &project.inbox {
            add(&mut lines, entry);
        }
        if let Some(outcome) = Self::persisted_outcome(project) {
            lines.push((None, "Project outcome".to_owned(), INFO));
            add(&mut lines, &outcome);
        }
        if let Some(brief) = self.brief() {
            for section in &brief.sections {
                let color = if section.title == "Verified results" && !section.entries.is_empty() {
                    SUCCESS
                } else {
                    INFO
                };
                lines.push((
                    None,
                    format!("{} · {}", section.title, section.entries.len()),
                    color,
                ));
                for entry in &section.entries {
                    add(&mut lines, entry);
                }
            }
        }
        canvas.text(
            5,
            5,
            right,
            &truncate(&page::buttons(project.inbox.len()), width - 10),
            INFO,
            false,
        );
        let rows = page::arrange(&lines, width);
        let selected = rows
            .iter()
            .position(|row| row.iter().any(|cell| cell.line.0 == Some(cursor)))
            .unwrap_or(0);
        let detail = self
            .selected
            .as_ref()
            .filter(|_| cursor > 0)
            .map(|entry| {
                let mut detail = wrap(&safe(&named(project, entry)), measure);
                if let Some(meta) = &entry.detail {
                    detail.extend(wrap(&safe(meta), measure));
                }
                detail
            })
            .unwrap_or_default();
        let available = height - 8;
        let shown = detail.len().min(available / 2);
        let top = self.scroll.get().min(detail.len().saturating_sub(shown));
        self.scroll.set(top);
        let viewport = available - shown;
        let first = selected
            .saturating_sub(viewport / 2)
            .min(rows.len().saturating_sub(viewport));
        for (row, cells) in rows.iter().skip(first).take(viewport).enumerate() {
            let y = 6 + row;
            for cell in cells {
                let (id, text, color) = cell.line;
                let end = (cell.x + cell.width).min(right);
                if let Some(id) = id {
                    self.hits
                        .borrow_mut()
                        .push((y, cell.x, cell.x + cell.width, *id));
                }
                let active = *id == Some(cursor);
                if active {
                    canvas.band(cell.x, y, cell.width, SELECTED);
                    canvas.text(cell.x + 1, y, end, "▸", INFO, true);
                }
                let indent = if id.is_some() { 4 } else { 2 };
                canvas.text(
                    cell.x + indent,
                    y,
                    end,
                    &truncate(text, cell.width.saturating_sub(indent + 1)),
                    *color,
                    active || id.is_none(),
                );
            }
        }
        if rows.len() > viewport {
            scrollbar(&mut canvas, (width - 4, 6, viewport), rows.len(), first);
        }
        for (row, text) in detail.iter().skip(top).take(shown).enumerate() {
            canvas.text(
                7,
                6 + viewport + row,
                right,
                text,
                if row == 0 && top == 0 { TEXT } else { QUIET },
                false,
            );
        }
        if detail.len() > shown {
            canvas.text(
                5,
                height - 2,
                right,
                &format!(
                    "PgUp/PgDn · {}–{} of {}",
                    top + 1,
                    top + shown,
                    detail.len()
                ),
                INFO,
                false,
            );
        }
        canvas.frame(None)
    }
}

fn named(project: &Project, entry: &Entry) -> String {
    entry
        .session_id
        .as_deref()
        .and_then(|session| {
            let member = std::iter::once(&project.master)
                .chain(&project.members)
                .find(|member| member.session == session && !member.title.is_empty())?;
            let rest = entry.text.strip_prefix(session)?;
            Some(format!("{}{rest}", member.title))
        })
        .unwrap_or_else(|| entry.text.clone())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{testing, theme, wire};
    use ycoding_protocol::{OPERATIONS, domain_json};

    fn project() -> Project {
        Project::parse(&json!({
            "id":"cgrp_demo", "name":"Client release", "revision":4, "active":false,
            "master":{"sessionID":"ses_lead", "title":"Lead", "pending":[]}, "members":[]
        }))
        .unwrap()
    }

    fn brief() -> Brief {
        let data = json!({"data":{
            "groupID":"cgrp_demo", "masterSessionID":"ses_lead", "groupRevision":4,
            "active":false, "revision":"revision-opaque", "changed":true, "truncated":true,
            "outcomes":[{"workID":"verify", "kind":"assignment", "objective":"Ship the reader", "acceptance":"Both themes", "state":"verified", "revision":7, "occurrence":1, "priority":3, "dependsOnTaskIDs":[], "evidence":"Layout passed"}],
            "workers":[{"sessionID":"ses_reader", "state":"waiting", "uncertain":true, "stopped":false, "pending":true}],
            "decisions":[{"key":"Language", "value":format!("日本語\u{1b}\u{202e}{}END", "例".repeat(350)), "revision":3, "supersedes":2}]
        }});
        let op = OPERATIONS
            .iter()
            .find(|op| op.diagnostic_name == "coordination.continuity")
            .unwrap();
        assert_eq!(op.operation_id, 6009);
        let bytes = domain_json::encode(&op.result_type, &wire::encode(data), 65536).unwrap();
        let result = wire::decode(domain_json::decode(&op.result_type, &bytes).unwrap()).unwrap();
        Brief::parse(&result["data"], "cgrp_demo", "ses_lead", 4, false).unwrap()
    }

    #[test]
    fn projection_is_scoped_single_flight_and_recovers_without_replay() {
        let mut home = Home::default();
        let mut generation = 0;
        let mut group = project();
        let (handle, observer) = AbortHandle::new_pair();
        home.start(&group, &mut generation, |_, _| handle);
        home.start(&group, &mut generation, |_, _| panic!("duplicated request"));
        group.revision += 1;
        home.refresh(&group);
        assert!(observer.handle().is_aborted());
        home.start(&group, &mut generation, |_, _| AbortHandle::new_pair().0);
        home.settle(1, Ok(brief()));
        assert!(home.brief().is_none());
        home.settle(2, Err("Read refused".into()));
        let size = (80, 24);
        let frame = home.render(Canvas::new(size), size, &group, None);
        assert!(frame.lines[3].text.contains("[r] Retry · Read refused"));
        home.start(&group, &mut generation, |_, _| {
            panic!("replayed failed read")
        });
        group.revision = 4;
        home.refresh(&group);
        home.start(&group, &mut generation, |_, _| AbortHandle::new_pair().0);
        home.settle(3, Ok(brief()));
        assert!(home.brief().is_some());
        group.master.session = "ses_new".into();
        home.refresh(&group);
        assert!(home.brief().is_none());
    }

    #[test]
    fn scoped_wire_snapshot_renders_to_narrow_and_wide_cells_with_keyboard_provenance() {
        let group = project();
        let mut home = Home::default();
        home.result = Some(Ok(brief()));
        for (size, light) in [((80, 24), true), ((140, 40), false)] {
            let render = |home: &Home| {
                let mut frame = home.render(Canvas::new(size), size, &group, None);
                if light {
                    theme::apply_light(&mut frame, theme::DEFAULT);
                }
                let grid = testing::grid(&frame);
                assert_eq!((grid.width, grid.height), size);
                assert!(
                    frame
                        .lines
                        .iter()
                        .all(|line| !crate::terminal_text::needs_escape(&line.text))
                );
                grid.rows().join("\n")
            };
            home.key(&Key::Home, &group, false);
            let initial = render(&home);
            assert!(
                initial.contains("Outcome (partial) · Ship the reader")
                    && initial.contains("paused"),
                "{initial}"
            );
            assert!(initial.find("Next ·").unwrap() < initial.find("Master conversation").unwrap());
            assert!(initial.contains("Verified results · 1") && initial.contains("uncertain"));
            assert!(!initial.contains("Layout passed"));
            assert!(matches!(home.key(&Key::Down, &group, false), Outcome::None));
            assert!(
                matches!(home.key(&Key::Enter, &group, false), Outcome::Open(id) if id == "ses_reader")
            );
            home.key(&Key::Down, &group, false);
            assert!(render(&home).contains("Evidence: Layout passed"));
            home.key(&Key::Down, &group, false);
            assert!(render(&home).contains(r"\u{1b}\u{202e}"));
            for _ in 0..15 {
                home.key(&Key::PageDown, &group, false);
            }
            assert!(render(&home).contains("Supersedes revision 2"));
            home.key(&Key::End, &group, false);
            assert!(render(&home).contains("snapshot revision-opaque"));
            assert!(matches!(
                home.key(&Key::Enter, &group, false),
                Outcome::None
            ));
        }
    }

    #[test]
    fn persisted_outcome_renders_alongside_continuity_without_replacing_it_or_sending() {
        let group = Project::parse(&json!({
            "id": "cgrp_demo",
            "name": "Client release",
            "revision": 4,
            "active": true,
            "outcome": "Ship v3 parity\u{1b}[31m",
            "master": {"sessionID": "ses_lead", "title": "Lead", "pending": []},
            "members": []
        }))
        .unwrap();
        let mut home = Home::default();
        home.result = Some(Ok(brief()));
        for (size, light) in [((80, 24), true), ((140, 40), false)] {
            let mut frame = home.render(Canvas::new(size), size, &group, None);
            if light {
                theme::apply_light(&mut frame, theme::DEFAULT);
            }
            let grid = testing::grid(&frame);
            assert_eq!((grid.width, grid.height), size);
            assert!(
                frame
                    .lines
                    .iter()
                    .all(|line| !crate::terminal_text::needs_escape(&line.text))
            );
            let text = grid.rows().join("\n");
            assert!(
                text.contains("Project outcome") && text.contains(r"Ship v3 parity\u{1b}[31m"),
                "{text}"
            );
            assert!(
                text.contains("Outcome (partial) · Ship the reader")
                    && text.contains("Next ·")
                    && text.contains("Verified results · 1"),
                "{text}"
            );
        }
        home.key(&Key::Home, &group, false);
        assert!(matches!(
            home.key(&Key::Enter, &group, false),
            Outcome::Open(id) if id == "ses_lead"
        ));
        assert!(matches!(home.key(&Key::Down, &group, false), Outcome::None));
        assert!(matches!(
            home.key(&Key::Enter, &group, false),
            Outcome::None
        ));
        assert!(matches!(home.key(&Key::Down, &group, false), Outcome::None));
        assert!(matches!(
            home.key(&Key::Enter, &group, false),
            Outcome::Open(id) if id == "ses_reader"
        ));

        assert!(
            Project::parse(&json!({
                "id": "cgrp_blank",
                "name": "Blank outcome",
                "revision": 4,
                "active": false,
                "outcome": "   ",
                "master": {"sessionID": "ses_lead", "title": "Lead", "pending": []},
                "members": []
            }))
            .is_none()
        );

        for raw in [
            json!({
                "id": "cgrp_null",
                "name": "Null outcome",
                "revision": 4,
                "active": false,
                "outcome": null,
                "master": {"sessionID": "ses_lead", "title": "Lead", "pending": []},
                "members": []
            }),
            json!({
                "id": "cgrp_absent",
                "name": "Absent outcome",
                "revision": 4,
                "active": false,
                "master": {"sessionID": "ses_lead", "title": "Lead", "pending": []},
                "members": []
            }),
        ] {
            let group = Project::parse(&raw).unwrap();
            let mut home = Home::default();
            home.result = Some(Ok(brief()));
            let frame = home.render(Canvas::new((140, 40)), (140, 40), &group, None);
            let text = testing::grid(&frame).rows().join("\n");
            assert!(!text.contains("Project outcome"), "{text}");
            assert!(matches!(home.key(&Key::Down, &group, false), Outcome::None));
            assert!(matches!(
                home.key(&Key::Enter, &group, false),
                Outcome::Open(id) if id == "ses_reader"
            ));
        }
    }

    #[test]
    fn a_member_is_named_instead_of_its_session_id() {
        let group = Project::parse(&json!({
            "id":"cgrp_demo", "name":"Client release", "revision":4, "active":false,
            "master":{"sessionID":"ses_lead", "title":"Lead", "pending":[]},
            "members":[{"sessionID":"ses_reader", "title":"Reader worker", "pending":[]}]
        }))
        .unwrap();
        let mut home = Home::default();
        home.result = Some(Ok(brief()));
        let size = (140, 40);
        let frame = home.render(Canvas::new(size), size, &group, None);
        let text = testing::grid(&frame).rows().join("\n");
        assert!(
            text.contains("Reader worker \u{b7} waiting")
                && !text.contains("ses_reader \u{b7} waiting"),
            "{text}"
        );
    }
}
