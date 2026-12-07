use serde_json::Value;
use std::{
    collections::{BTreeMap, HashMap, HashSet, hash_map::RandomState},
    env,
    hash::{BuildHasher, Hasher},
    io,
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use ycoding_client::{
    executor::{
        Backend, Checkpoint, Error, EventDetail, EventKind, EventStream, Fence, NativeExecutor,
        Operation, Payload, SessionRead, Settlement, Workspace, codex,
    },
    to_json,
};

enum Mode<'a> {
    Auth,
    Smoke(&'a Path),
    Audit(&'a [PathBuf]),
    View(&'a str, Option<usize>),
}

#[compio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = env::args_os().skip(1).map(PathBuf::from).collect();
    let (registration, mode) = match args.as_slice() {
        [registration] => (registration, Mode::Auth),
        [registration, directory] => (registration, Mode::Smoke(directory)),
        [registration, flag, sessions @ ..] if flag.as_os_str() == "--audit" && !sessions.is_empty() => (registration, Mode::Audit(sessions)),
        [registration, flag, session, view_args @ ..] if flag.as_os_str() == "--view" => {
            let selection = match view_args {
                [] => None,
                [flag, row] if flag.as_os_str() == "--expand" => Some(row.to_str().and_then(|row| row.parse::<usize>().ok()).filter(|row| *row > 0).ok_or_else(|| io::Error::other("expand requires a positive row number"))?),
                _ => return Err(io::Error::other("use --view SESSION_ID [--expand ROW]").into()),
            };
            (registration, Mode::View(session_id(session)?, selection))
        }
        _ => return Err(io::Error::other("usage: executor_reference REGISTRATION [EMPTY_TEST_DIRECTORY | --audit SESSION_ID ... | --view SESSION_ID [--expand ROW]]").into()),
    };
    let mut executor = NativeExecutor::connect(registration).await?;
    let fence = executor.fence()?;
    eprintln!(
        "authenticated native connection; matching_contract={}",
        executor.has_matching_contract(&fence)?
    );
    let result = async {
        match mode {
            Mode::Auth => Ok(()),
            Mode::Smoke(directory) => {
                let evidence = smoke(&executor, &fence, directory).await?;
                let current = executor.reconnect(registration).await?;
                verify_reconnect(&executor, &fence, &current, evidence).await
            }
            Mode::Audit(ids) => audit(&executor, &fence, ids).await,
            Mode::View(id, selection) => view(&executor, &fence, id, selection).await,
        }
    }
    .await;
    let shutdown = executor.shutdown().await;
    result?;
    shutdown?;
    Ok(())
}

struct Smoke {
    id: String,
    checkpoint: Checkpoint,
    delivered: usize,
}

async fn smoke(
    backend: &impl Backend,
    fence: &Fence,
    directory: &Path,
) -> Result<Smoke, Box<dyn std::error::Error>> {
    let directory = directory.canonicalize()?;
    require(
        directory.read_dir()?.next().is_none(),
        "test directory is not empty",
    )?;
    let directory = directory
        .to_str()
        .ok_or_else(|| io::Error::other("test directory is not UTF-8"))?;
    let page = isolated_page(backend, fence, directory).await?;
    let id = match page.as_slice() {
        [] => {
            let mut nonce = RandomState::new().build_hasher();
            nonce.write_u128(SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos());
            let id = format!("ses_executor_ref_{:016x}", nonce.finish());
            let created = backend
                .execute(
                    fence,
                    Operation::CreateSession {
                        id: Some(id.clone()),
                        workspace: Workspace {
                            directory: directory.into(),
                            id: None,
                        },
                        title: Some("Executor reference check".into()),
                        model: None,
                    },
                )
                .await
                .map_err(|error| format!("create: {error}"))?;
            let info = json(created.data())?;
            require(
                created.settlement == Settlement::Acknowledged
                    && info["id"] == id
                    && info["location"]["directory"] == directory,
                "create returned a different session or directory",
            )?;
            id
        }
        [row] => row["id"]
            .as_str()
            .filter(|id| {
                id.starts_with("ses_executor_ref_")
                    && row["location"]["directory"] == directory
                    && row["title"] == "Executor reference check"
            })
            .ok_or_else(|| io::Error::other("directory belongs to a different session"))?
            .to_owned(),
        _ => return Err(io::Error::other("directory has more than one session").into()),
    };
    let listed = isolated_page(backend, fence, directory).await?;
    require(
        matches!(listed.as_slice(), [row] if row["id"] == id),
        "the isolated directory did not list exactly the reference session",
    )?;

    let snapshot = backend
        .execute(
            fence,
            Operation::ResumeSession {
                session_id: id.clone(),
                before: None,
                limit: None,
            },
        )
        .await
        .map_err(|error| format!("resume: {error}"))?;
    let snapshot_checkpoint = snapshot
        .checkpoint
        .ok_or_else(|| io::Error::other("snapshot has no checkpoint"))?;
    require(
        snapshot_checkpoint.session_id == id
            && snapshot_checkpoint.source_epoch == backend.source_epoch(fence)?,
        "snapshot identity changed",
    )?;
    let history = backend
        .execute(
            fence,
            Operation::ReadSession {
                session_id: id.clone(),
                read: SessionRead::Messages,
            },
        )
        .await
        .map_err(|error| format!("history: {error}"))?;
    require(
        items(&json(history.data())?["data"])?.is_empty(),
        "an unused session returned message history",
    )?;

    let models = backend
        .execute(
            fence,
            Operation::ListModels {
                workspace: Workspace {
                    directory: directory.into(),
                    id: None,
                },
            },
        )
        .await
        .map_err(|error| format!("model catalog: {error}"))?;
    let model_count = items(&json(models.data())?)?.len();
    println!("read native model catalog: {model_count} records");
    let mut replay = backend
        .replay(fence, &id, None, false)
        .await
        .map_err(|error| format!("replay: {error}"))?;
    let mut delivered = HashSet::new();
    let mut created = false;
    while let Some(event) = compio::time::timeout(Duration::from_secs(10), replay.next()).await?? {
        if event.kind != EventKind::Synced {
            let checkpoint = event
                .checkpoint
                .ok_or_else(|| io::Error::other("durable event has no checkpoint"))?;
            require(
                checkpoint.session_id == id && delivered.insert(checkpoint.after),
                "replay repeated a position or returned another session",
            )?;
            created |= matches!(event.name.as_str(), "session.created" | "session.created.2");
        }
    }
    require(
        created && !delivered.is_empty(),
        "replay did not return the native creation event",
    )?;
    let checkpoint = replay
        .checkpoint()
        .ok_or_else(|| io::Error::other("replay has no cursor"))?
        .clone();
    require(
        checkpoint == snapshot_checkpoint,
        "the snapshot and replay watermarks disagree",
    )?;

    Ok(Smoke {
        id,
        checkpoint,
        delivered: delivered.len(),
    })
}

async fn verify_reconnect(
    backend: &impl Backend,
    old: &Fence,
    current: &Fence,
    evidence: Smoke,
) -> Result<(), Box<dyn std::error::Error>> {
    let Smoke {
        id,
        checkpoint,
        delivered,
    } = evidence;
    let stale = backend
        .execute(
            old,
            Operation::InterruptSession {
                session_id: id.clone(),
            },
        )
        .await;
    require(
        matches!(stale, Err(Error::StaleConnection)),
        "stale request was not fenced",
    )?;
    let mut stale_source = checkpoint.clone();
    stale_source.source_epoch.push_str("-stale");
    let stale = backend
        .replay(current, &id, Some(&stale_source), false)
        .await;
    require(
        matches!(stale, Err(Error::ResyncRequired(_))),
        "checkpoint source was not fenced",
    )?;
    let mut resumed = backend
        .replay(current, &id, Some(&checkpoint), false)
        .await?;
    let mut synced = false;
    while let Some(event) = compio::time::timeout(Duration::from_secs(10), resumed.next()).await?? {
        require(
            event.kind == EventKind::Synced && !synced,
            "reconnect repeated a durable position or watermark",
        )?;
        synced = true;
    }
    require(
        synced && resumed.checkpoint() == Some(&checkpoint),
        "resumed stream lost the durable watermark",
    )?;
    let mut transient = backend.transient(current, &id).await?;
    let connected = compio::time::timeout(Duration::from_secs(10), transient.next()).await??;
    require(
        connected
            .is_some_and(|event| event.kind == EventKind::Connected && event.checkpoint.is_none()),
        "transient subscription did not report native readiness",
    )?;
    let interrupted = backend
        .execute(current, Operation::InterruptSession { session_id: id })
        .await?;
    require(
        interrupted.settlement == Settlement::Acknowledged,
        "session interrupt was not acknowledged",
    )?;
    println!(
        "verified isolated session, list, resume, empty history, durable replay ({} positions), reconnect fencing and deduplication, transient readiness, and idle native interrupt",
        delivered
    );
    Ok(())
}

async fn isolated_page(
    backend: &impl Backend,
    fence: &Fence,
    directory: &str,
) -> Result<Vec<Value>, Box<dyn std::error::Error>> {
    let listed = backend
        .execute(
            fence,
            codex::decode(
                "thread/list",
                serde_json::json!({"cwd":directory,"limit":2}),
            )?,
        )
        .await
        .map_err(|error| format!("list: {error}"))?;
    json(listed.data())?["data"]
        .as_array()
        .cloned()
        .ok_or_else(|| io::Error::other("missing session list rows").into())
}

async fn audit(
    backend: &impl Backend,
    fence: &Fence,
    ids: &[PathBuf],
) -> Result<(), Box<dyn std::error::Error>> {
    for (index, id) in ids.iter().enumerate() {
        let id = session_id(id)?;
        let (details, counts) = collect_view(backend, fence, id)
            .await
            .map_err(|error| io::Error::other(format!("audit view failed: {error}")))?;
        let commands = details.iter().filter(|detail| matches!(detail, EventDetail::Command(command) if command.command.is_some() && command.output.is_some() && command.exit.is_some())).count();
        println!(
            "audit session {}: durable categories {counts:?}; correlated command/output/exit {commands}",
            index + 1
        );
        let patches = details
            .iter()
            .filter(|detail| matches!(detail, EventDetail::FileChange { .. }))
            .count();
        println!(
            "audit session {}: rendered file-change rows {patches}",
            index + 1
        );
        let mut item_counts = Vec::new();
        for (label, operation) in [
            (
                "messages",
                Operation::ReadSession {
                    session_id: id.into(),
                    read: SessionRead::Messages,
                },
            ),
            (
                "subagents-page",
                Operation::ListSubagents {
                    parent_id: id.into(),
                    cursor: None,
                    limit: None,
                },
            ),
        ] {
            let reply = backend
                .execute(fence, operation)
                .await
                .map_err(|_| io::Error::other(format!("audit {label} read failed")))?;
            let data =
                json(reply.data()).map_err(|_| io::Error::other("audit list did not decode"))?;
            let rows = items(&data["data"])?;
            item_counts.push((label, rows.len()));
        }
        println!("audit session {}: native items {item_counts:?}", index + 1);
    }
    Ok(())
}

fn session_id(path: &Path) -> io::Result<&str> {
    path.to_str()
        .filter(|id| id.starts_with("ses_"))
        .ok_or_else(|| io::Error::other("invalid session ID"))
}

async fn view(
    backend: &impl Backend,
    fence: &Fence,
    id: &str,
    expanded: Option<usize>,
) -> Result<(), Box<dyn std::error::Error>> {
    backend
        .execute(
            fence,
            Operation::ReadSession {
                session_id: id.into(),
                read: SessionRead::Info,
            },
        )
        .await?;
    let (details, _) = collect_view(backend, fence, id).await?;
    print!("{}", render(&details, expanded)?);
    Ok(())
}

async fn collect_view(
    backend: &impl Backend,
    fence: &Fence,
    id: &str,
) -> Result<(Vec<EventDetail>, BTreeMap<&'static str, usize>), Box<dyn std::error::Error>> {
    let mut replay = backend.replay(fence, id, None, false).await?;
    let mut details = Vec::new();
    let mut commands = HashMap::new();
    let mut counts = BTreeMap::new();
    while let Some(event) = compio::time::timeout(Duration::from_secs(10), replay.next()).await?? {
        let label = match event.kind {
            EventKind::Message => "message",
            EventKind::Command => "command",
            EventKind::Output => "output",
            EventKind::Diff => "file-change",
            EventKind::Subagent => "subagent",
            EventKind::Decision => "decision",
            EventKind::Synced => "synced",
            _ => "other",
        };
        *counts.entry(label).or_insert(0) += 1;
        if let Some(detail) = event.detail {
            add_detail(&mut details, &mut commands, detail);
        }
    }
    if !details
        .iter()
        .any(|detail| matches!(detail, EventDetail::FileChange { .. }))
    {
        let reply = backend
            .execute(
                fence,
                Operation::ReadSession {
                    session_id: id.into(),
                    read: SessionRead::FileChanges,
                },
            )
            .await?;
        details.extend(reply.file_changes()?);
    }
    Ok((details, counts))
}

fn add_detail(
    details: &mut Vec<EventDetail>,
    commands: &mut HashMap<String, usize>,
    detail: EventDetail,
) {
    match detail {
        EventDetail::Command(update) => {
            let index = *commands.entry(update.id.clone()).or_insert(details.len());
            if let Some(EventDetail::Command(command)) = details.get_mut(index) {
                if update.command.is_some() {
                    command.command = update.command;
                }
                if update.output.is_some() {
                    command.output = update.output;
                }
                if update.exit.is_some() {
                    command.exit = update.exit;
                }
            } else {
                details.push(EventDetail::Command(update));
            }
        }
        change => details.push(change),
    }
}

fn render(
    details: &[EventDetail],
    expanded: Option<usize>,
) -> Result<String, Box<dyn std::error::Error>> {
    use std::fmt::Write;
    if expanded.is_some_and(|row| row == 0 || row > details.len()) {
        return Err(io::Error::other("expand row is outside the available items").into());
    }
    let mut view = String::new();
    for (index, detail) in details.iter().enumerate() {
        let row = index + 1;
        match detail {
            EventDetail::Command(command) => {
                let summary = command
                    .command
                    .as_deref()
                    .and_then(|line| line.lines().next())
                    .unwrap_or("Command output");
                writeln!(view, "[{row}] Command: {}", terminal(summary, false))?;
                if expanded == Some(row) {
                    if let Some(line) = &command.command {
                        writeln!(view, "Command:\n{}", terminal(line, true))?;
                    }
                    if let Some(exit) = command.exit {
                        writeln!(view, "Exit: {exit}")?;
                    }
                    if let Some(output) = &command.output {
                        writeln!(view, "Output:\n{}", terminal(output, true))?;
                    }
                }
            }
            EventDetail::FileChange {
                path,
                patch,
                additions,
                deletions,
            } => {
                writeln!(
                    view,
                    "[{row}] File change: {} (+{additions} -{deletions})",
                    terminal(path, false)
                )?;
                if expanded == Some(row) {
                    writeln!(view, "Patch:\n{}", terminal(patch, true))?;
                }
            }
        }
    }
    Ok(view)
}

fn terminal(text: &str, multiline: bool) -> String {
    let mut escaped = String::with_capacity(text.len());
    for ch in text.chars() {
        if ch.is_control() && !(multiline && matches!(ch, '\n' | '\t')) {
            escaped.extend(ch.escape_default());
        } else {
            escaped.push(ch);
        }
    }
    escaped
}

fn items(data: &Value) -> io::Result<&[Value]> {
    data.as_array()
        .map(Vec::as_slice)
        .ok_or_else(|| io::Error::other("missing native items"))
}

fn json(value: &Payload) -> Result<Value, Box<dyn std::error::Error>> {
    Ok(serde_json::from_str(&ycoding_schema::stringify_json(
        &to_json(value.clone())?,
    ))?)
}

fn require(condition: bool, message: &'static str) -> io::Result<()> {
    if condition {
        Ok(())
    } else {
        Err(io::Error::other(message))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ycoding_client::executor::CommandUpdate;

    #[test]
    fn selects_command_output_or_patch_without_exposing_other_details() {
        let mut details = Vec::new();
        let mut commands = HashMap::new();
        for detail in [
            EventDetail::Command(CommandUpdate {
                id: "command-1".into(),
                command: Some("printf hello".into()),
                output: None,
                exit: None,
            }),
            EventDetail::FileChange {
                path: "fixture.txt".into(),
                patch: "+patch body".into(),
                additions: 1,
                deletions: 0,
            },
            EventDetail::Command(CommandUpdate {
                id: "command-1".into(),
                command: None,
                output: Some("hello\n\u{1b}[2J".into()),
                exit: Some(0),
            }),
        ] {
            add_detail(&mut details, &mut commands, detail);
        }
        assert_eq!(
            render(&details, None).unwrap(),
            "[1] Command: printf hello\n[2] File change: fixture.txt (+1 -0)\n"
        );
        let expanded = render(&details, Some(1)).unwrap();
        assert!(expanded.contains("Exit: 0\nOutput:\nhello\n\\u{1b}[2J"));
        assert!(!expanded.contains("patch body"));
        let expanded = render(&details, Some(2)).unwrap();
        assert!(expanded.contains("Patch:\n+patch body"));
        assert!(!expanded.contains("Exit: 0"));
        assert!(render(&details, Some(3)).is_err());
    }
}
