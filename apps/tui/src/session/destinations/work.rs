use super::{
    Action, App, Command, Content, Detail, Do, Modal, Next, Row, decision, decision_id, field,
    fingerprint, switcher,
};
use crate::{
    composer, decision_history, files, history, image_view,
    operations::{self, Kind, Target},
    shell, terminal, undo,
};

#[derive(Clone, Debug, PartialEq)]
pub(super) enum Intent {
    Inspect(Target),
    Stop(Target),
    Archive(Target),
    Restore(Target),
    File(files::FileRef),
    Image(usize, usize),
    Compare(&'static str),
    Prompt(String, String),
    Decision(decision::Identity, String),
    RefreshHistory,
}

#[derive(Default)]
pub(super) struct State {
    archived: Option<Target>,
}

impl State {
    pub(super) fn back(&mut self) -> bool {
        self.archived.take().is_some()
    }
}

fn action(label: impl Into<String>, value: impl Into<String>, intent: Intent) -> Row {
    Row::new(label, value, Do::Work(intent))
}

fn inventory(app: &App, id: &str) -> Content {
    let mut rows = Vec::new();
    let stop = id == "stop";
    if id != "shell"
        && let Some(page) = app
            .composer
            .page
            .as_ref()
            .filter(|page| Some(&page.parent) == composer::parent(app).as_ref())
    {
        for task in &page.tasks {
            let state = field(task, "state").unwrap_or("unknown");
            if stop && !operations::active(state) {
                continue;
            }
            let Some(target) = Target::agent(task)
                .filter(|t| t.owner == page.parent && !switcher::suppressed(app, &t.id))
            else {
                continue;
            };
            let label = field(task, "description")
                .or_else(|| field(task, "agent"))
                .unwrap_or(&target.id)
                .to_owned();
            let description = format!(
                "{} · owner {} · run {}\n{}",
                target.id,
                target.owner,
                target.run.unwrap_or_default(),
                field(&task["progress"], "text").unwrap_or_default()
            );
            rows.push(
                action(
                    label,
                    state,
                    if stop {
                        Intent::Stop(target)
                    } else {
                        Intent::Inspect(target)
                    },
                )
                .describe(description),
            );
        }
    }
    if id != "agent" {
        for shell in &app.shells {
            if stop && shell.status() != "running" {
                continue;
            }
            let Some(target) =
                Target::shell(shell).filter(|target| !switcher::suppressed(app, &target.owner))
            else {
                continue;
            };
            let label = if shell.command().is_empty() {
                &shell.id
            } else {
                shell.command()
            };
            let description = format!(
                "{} · {} · {}\n{}",
                shell.label,
                shell.id,
                shell.owner,
                field(&shell.info, "cwd").unwrap_or("Directory not reported")
            );
            rows.push(
                action(
                    label,
                    shell.state(),
                    if stop {
                        Intent::Stop(target)
                    } else {
                        Intent::Inspect(target)
                    },
                )
                .describe(description),
            );
        }
    }
    let note = if !app.online {
        "Offline · reconnect for current task status"
    } else if !app.fresh {
        "Loading the current Session"
    } else if id != "agent" && app.shell_list_error.is_some() {
        app.shell_list_error
            .as_deref()
            .unwrap_or("Shells unavailable")
    } else if id != "agent"
        && matches!(
            app.shell_coverage,
            shell::Coverage::Partial | shell::Coverage::History
        )
    {
        "Partial shell inventory · refresh to check again"
    } else if rows.is_empty() {
        match id {
            "agent" => "No verified agent in this window",
            "shell" => "No verified shell in this window",
            _ => "No confirmed running task in this window",
        }
    } else if stop {
        "Choose a running task to review. Nothing has been stopped."
    } else {
        "Choose an execution to inspect"
    };
    if id != "shell" {
        rows.push(Row::link("All subagents", "Browse", "subagents"));
    }
    if id != "agent" {
        rows.push(Row::link("All shells", "Browse", "shells"));
        rows.push(Row::go("shellarchive"));
    }
    if id == "shell" {
        rows.push(Row::go("terminal"));
    }
    Content::new(note, rows)
}

fn retained(app: &App) -> impl Iterator<Item = (Target, &str, &str)> {
    let session = app.id.as_deref();
    let from_session = composer::archived_shells(app)
        .filter(|shell| shell.status() != "running")
        .filter_map(|shell| Some((Target::shell(shell)?, shell.command(), shell.status())));
    let from_team = app
        .operations
        .removed
        .iter()
        .rev()
        .filter(move |row| {
            row.kind == Kind::Shell
                && !operations::active(&row.state)
                && (Some(row.root.as_str()) == session || Some(row.owner.as_str()) == session)
        })
        .map(|row| {
            (
                Target::recorded(row),
                row.title.as_str(),
                row.state.as_str(),
            )
        });
    from_session.chain(from_team).filter(move |(target, _, _)| {
        !switcher::suppressed(app, &target.owner)
            && !app.shells.iter().any(|shell| shell.id == target.id)
    })
}

fn archive(detail: &Detail, app: &App) -> Content {
    if let Some(target) = &detail.work.archived {
        let Some((_, command, status)) = retained(app).find(|(current, _, _)| current == target)
        else {
            return Content::new("This shell is no longer archived.", [Row::go("shells")]);
        };
        return Content::gate(
            "Restore shell?",
            format!(
                "{command}\n{} · {} · {status}\nRestore this record without rerunning the command?",
                target.owner, target.id
            ),
            [
                Row::new("Cancel", "Esc", Do::Back),
                action("Restore shell", "Restore", Intent::Restore(target.clone())),
            ],
        );
    }
    let mut rows = retained(app)
        .map(|(target, command, status)| {
            let description = format!(
                "{} · {} · Restore this retained record",
                target.owner, target.id
            );
            action(command, status, Intent::Archive(target)).describe(description)
        })
        .collect::<Vec<_>>();
    let note = if rows.is_empty() {
        "No archived shells in this Session"
    } else {
        "Removed records · restoring does not run a command"
    };
    rows.push(Row::link("Ended and running shells", "Browse", "shells"));
    Content::new(note, rows)
}

fn documents(app: &App, id: &str) -> Content {
    let images = id == "image";
    let mut rows = Vec::new();
    if images {
        rows.extend(app.draft.images().iter().enumerate().map(|(i, file)| {
            action(
                &file.name,
                "Draft",
                Intent::Image(i, std::sync::Arc::as_ptr(file) as usize),
            )
            .describe(format!(
                "{} · {} bytes · Fit or zoom",
                file.mime,
                file.bytes.len()
            ))
        }));
    }
    for file in files::documents(app) {
        if images
            && !file.name.rsplit_once('.').is_some_and(|(_, extension)| {
                matches!(
                    extension.to_ascii_lowercase().as_str(),
                    "png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp" | "tiff" | "avif"
                )
            })
        {
            continue;
        }
        let source = file.source().to_owned();
        rows.push(
            action(
                file.name.clone(),
                if images { "Preview" } else { "Open" },
                Intent::File(file),
            )
            .describe(source),
        );
    }
    let note = if rows.is_empty() {
        if images {
            "No images in this draft or conversation window"
        } else {
            "No artifacts in the loaded conversation"
        }
    } else if images {
        "Fit and zoom · select an image"
    } else {
        "Select a recorded attachment or written file"
    };
    rows.push(Row::link("All files", "Browse", "files"));
    if !images {
        rows.extend([
            Row::go("image"),
            Row::go("answer"),
            Row::link("Save a copy", "Export", "export"),
        ]);
    }
    Content::new(note, rows)
}

fn restore(app: &App) -> Content {
    let mut rows = Vec::new();
    for msg in app.transcript.before_staged().iter().rev() {
        let Some((id, text)) = undo::prompt(app, msg) else {
            continue;
        };
        let label = if text.trim().is_empty() {
            "Attachment prompt".into()
        } else {
            terminal::trim_cells(text, 110)
        };
        rows.push(
            action(
                label,
                "Review restore",
                Intent::Prompt(id.into(), fingerprint(text.as_bytes())),
            )
            .describe(format!("{id} · Check the affected files before restoring.")),
        );
    }
    let note = if rows.is_empty() {
        "No recorded prompt available to restore"
    } else if app.transcript.running {
        "Wait for the current run to finish"
    } else {
        "Choose a turn. Review the files before confirming."
    };
    if app.transcript.older_than_newest() {
        rows.push(Row::command(
            "Find an earlier prompt",
            "Older",
            Command::LoadOlder,
        ));
    }
    rows.push(Row::go("changes"));
    Content::new(note, rows)
}

fn revision(request: &decision::Pending) -> String {
    fingerprint(format!("{request:?}").as_bytes())
}

fn requests(detail: &Detail, app: &App) -> Content {
    let mut rows = app
        .decisions_by_arrival()
        .into_iter()
        .filter(|pending| {
            decision_id(pending) == detail.id
                && pending
                    .location
                    .as_ref()
                    .is_none_or(|location| location == &app.location)
        })
        .map(|pending| {
            let owner = pending
                .identity
                .child_session()
                .or_else(|| pending.identity.owner_session())
                .unwrap_or("Location");
            let title = pending
                .list_preview()
                .unwrap_or_else(|| pending.title.clone());
            action(
                title,
                pending.kind_label(),
                Intent::Decision(pending.identity.clone(), revision(pending)),
            )
            .describe(format!(
                "{} · {owner}\n{}",
                pending.identity.id(),
                pending.title
            ))
        })
        .collect::<Vec<_>>();
    let note = if rows.is_empty() {
        "No matching pending request"
    } else {
        "Choose a request to inspect before answering"
    };
    rows.extend([Row::go("reviews"), Row::go("decisions")]);
    Content::new(note, rows)
}

fn receipts(app: &App) -> Content {
    let state = &app.decision_history;
    let note = if !app.online {
        "Offline · reconnect to read decision history"
    } else if state.entries.is_empty() || state.error.is_some() || state.loading {
        decision_history::empty_message(state)
    } else {
        "Resolved requests · read-only"
    };
    let mut rows = Vec::new();
    if app.online && state.loaded && !state.loading && state.error.is_none() {
        rows.extend(state.entries.iter().map(|entry| {
            Row::fact(
                &entry.outcome,
                decision_history::format_timestamp(entry.timestamp_ms),
            )
            .key(format!("receipt:{}", entry.id))
            .describe(format!(
                "{}\nSource: {}\nScope: {}\n{}\n{}",
                entry.id,
                entry.source.as_deref().unwrap_or("Unknown source"),
                entry.scope,
                entry.rules.join(", "),
                entry.detail.as_deref().unwrap_or_default()
            ))
        }));
    }
    if app.online && !state.loading {
        rows.push(action("Refresh history", "Read", Intent::RefreshHistory));
    }
    rows.push(Row::link("Back to decisions", "History", "decisions"));
    Content::new(note, rows)
}

pub(super) fn content(detail: &Detail, app: &App) -> Content {
    if matches!(
        detail.id,
        "agent"
            | "shell"
            | "stop"
            | "approve"
            | "guard"
            | "question"
            | "form"
            | "undo"
            | "restore"
            | "shellarchive"
    ) && let Err(reason) = detail.origin.verified(app)
    {
        return Content::new(
            reason,
            [Row::new("Choose a Session", "Open library", Do::Choose)],
        );
    }
    match detail.id {
        "agent" | "shell" | "stop" => inventory(app, detail.id),
        "shellarchive" => archive(detail, app),
        "team" | "tasks" | "subagents" | "shells" => Content::new(
            if app.online {
                "Choose a Session to inspect its work"
            } else {
                "Offline · task state not available"
            },
            [
                Row::new("Choose a Session", "Open library", Do::Choose),
                Row::go("team"),
                Row::go("swarm"),
            ],
        ),
        "diff" => {
            if !crate::palette::route_enabled(app, Command::Diff) {
                return Content::new(
                    "The diff viewer is disabled in this configuration.",
                    [Row::go("setintegrations"), Row::go("changes")],
                );
            }
            let mut rows = Vec::new();
            if app.id.is_some() {
                rows.extend([
                    action("Captured", "Current turn", Intent::Compare("turn")),
                    action(
                        "All captured changes",
                        "Session",
                        Intent::Compare("captured"),
                    ),
                ]);
            }
            rows.extend([
                action("Working", "Workspace", Intent::Compare("working")),
                action("Branch", "Main branch", Intent::Compare("branch")),
                Row::go("changes"),
            ]);
            Content::new(
                if app.online {
                    "Choose revisions · m reviewed · w needs work"
                } else {
                    "Offline · reconnect to compare revisions"
                },
                rows,
            )
        }
        "artifacts" | "artifact" | "image" => documents(app, detail.id),
        "answer" => Content::new(
            "No interactive answer in the latest messages",
            [Row::go("message"), Row::go("artifacts"), Row::go("find")],
        ),
        "undo" | "restore" => restore(app),
        "approve" | "guard" | "question" | "form" => requests(detail, app),
        "settled" => receipts(app),
        _ => unreachable!(),
    }
}

impl Detail {
    pub(super) fn work_action(&mut self, app: &mut App, intent: Intent) -> Next {
        if !self.origin.current(app) {
            self.fail("The current Session changed. Choose it again.");
            return Next::Stay;
        }
        if self.id != "diff"
            && let Err(reason) = self.origin.verified(app)
        {
            self.fail(reason);
            return Next::Stay;
        }
        match intent {
            Intent::Archive(target) => {
                self.work.archived = Some(target);
                self.reset();
                Next::Stay
            }
            Intent::RefreshHistory => {
                if app.decision_history.loading {
                    return Next::Stay;
                }
                app.decision_history.begin_load();
                Next::dispatch(Action::DecisionHistory)
            }
            other => Next::Use(Do::Work(other)),
        }
    }
}

impl App {
    pub(super) fn work_intent(&mut self, intent: Intent) -> Action {
        let Modal::Tool(page) = &self.modal else {
            return Action::None;
        };
        let Some(detail) = page
            .detail
            .as_deref()
            .filter(|detail| detail.origin.current(self))
        else {
            return Action::None;
        };
        let stop = matches!(intent, Intent::Stop(_));
        match intent {
            Intent::Inspect(target) | Intent::Stop(target) => {
                if switcher::suppressed(self, &target.owner)
                    || target.kind == Kind::Agent && switcher::suppressed(self, &target.id)
                {
                    self.status("The owner is no longer available.", true);
                    return Action::None;
                }
                self.remember_page();
                self.modal = Modal::Operations(Box::new(operations::Page::inspect(target, stop)));
            }
            Intent::Restore(target) => {
                if !self.can_write()
                    || detail.work.archived.as_ref() != Some(&target)
                    || !retained(self).any(|(item, _, _)| item == target)
                {
                    self.status(
                        "This shell cannot be restored. Check the current inventory.",
                        true,
                    );
                    return Action::None;
                }
                let Some(session) = self.id.clone() else {
                    return Action::None;
                };
                if composer::archived_shells(self)
                    .any(|shell| Target::shell(shell).as_ref() == Some(&target))
                {
                    self.modal = Modal::None;
                    return Action::Composer(composer::Op::ShellRecord {
                        session,
                        shell: target.id,
                        restore: true,
                    });
                }
                let mut page = operations::Page::open(operations::View::Tasks);
                let Some(request) = page.restore(&self.operations, &target) else {
                    return Action::None;
                };
                page.filtered(2);
                self.remember_page();
                self.modal = Modal::Operations(Box::new(page));
                return Action::Operations(request);
            }
            Intent::File(file) => {
                if !files::documents(self).contains(&file) {
                    self.status("This file is no longer in the selected conversation.", true);
                    return Action::None;
                }
                self.remember_page();
                return files::open_document(self, &file).map_or(Action::None, Action::Files);
            }
            Intent::Image(index, file) => {
                if self
                    .draft
                    .images()
                    .get(index)
                    .is_none_or(|current| std::sync::Arc::as_ptr(current) as usize != file)
                {
                    self.status("The attachment changed. Choose it again.", true);
                    return Action::None;
                }
                self.remember_page();
                image_view::open_draft(self, index);
            }
            Intent::Compare(mode) => {
                if !self.online
                    || self.id.is_some() && detail.origin.verified(self).is_err()
                    || !crate::palette::route_enabled(self, Command::Diff)
                {
                    self.status(
                        "Reconnect to the selected workspace before comparing revisions.",
                        true,
                    );
                    return Action::None;
                }
                self.remember_page();
                let next = history::compare(self, mode);
                return self.history(next);
            }
            Intent::Prompt(id, token) => {
                if !self.can_write() || self.transcript.running {
                    self.status(
                        "Wait for the current work to finish before restoring.",
                        true,
                    );
                    return Action::None;
                }
                let Some(text) =
                    undo::target(self, &id).filter(|text| fingerprint(text.as_bytes()) == token)
                else {
                    self.status("This turn changed. Nothing was restored.", true);
                    return Action::None;
                };
                let text = text.to_owned();
                self.remember_page();
                let next = undo::open(self, id, text);
                return self.act(next);
            }
            Intent::Decision(identity, token) => {
                let Some(request) = self
                    .decisions
                    .iter()
                    .find(|pending| {
                        pending.identity == identity
                            && revision(pending) == token
                            && decision_id(pending) == detail.id
                            && pending.location.as_ref().is_none_or(|location| {
                                self.forms_fresh && location == &self.location
                            })
                    })
                    .cloned()
                else {
                    self.status("Request changed. Choose a current request.", true);
                    return Action::None;
                };
                if !self.can_review()
                    || !request.is_review() && !self.gate_ready(&request)
                    || request
                        .identity
                        .owner_session()
                        .is_some_and(|owner| switcher::suppressed(self, owner))
                {
                    self.status("This request is no longer ready for review.", true);
                    return Action::None;
                }
                self.remember_page();
                self.open_decision(request);
                if let Some(draft) = &mut self.decision_draft {
                    draft.selected = None;
                }
                self.decision_page = true;
            }
            Intent::Archive(_) | Intent::RefreshHistory => unreachable!(),
        }
        Action::None
    }
}
