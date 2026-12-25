use crate::{process::guardrails::redact_value, session::prompt_cache::sha256};
use std::{
    fs,
    io::Read,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};
use ycoding_schema::JsonValue;

const TIMEOUT: Duration = Duration::from_millis(500);
const STATUS_BYTES: u64 = 256 * 1024;
const TEXT_BYTES: usize = 2048;
const HASHED_FILES: usize = 64;
const HASHED_BYTES: u64 = 1024 * 1024;
const LISTED_ENTRIES: usize = 30;
const SCANNED_ENTRIES: usize = 1_000;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Workspace {
    directory: PathBuf,
    pub revision: Option<String>,
}

pub(super) struct Snapshot {
    pub workspace: Workspace,
    pub text: Option<String>,
}

impl Workspace {
    pub(super) async fn unchanged(&self) -> bool {
        if self.revision.is_none() {
            return true;
        }
        read(&self.directory)
            .await
            .is_some_and(|now| now.workspace.revision == self.revision)
    }
}

pub(super) async fn read(directory: &Path) -> Option<Snapshot> {
    let directory = directory.to_path_buf();
    crate::exec::spawn_blocking(move || snapshot(directory))
        .await
        .ok()
        .flatten()
}

fn snapshot(directory: PathBuf) -> Option<Snapshot> {
    if !directory.is_dir() {
        return None;
    }
    let deadline = Instant::now() + TIMEOUT;
    let (text, revision) = match status(&directory, deadline) {
        Some(status) => (status.text(), status.revision(&directory, deadline)),
        None => (listing(&directory)?, None),
    };
    Some(Snapshot {
        workspace: Workspace {
            directory,
            revision,
        },
        text: bounded(text),
    })
}

struct Status {
    records: Vec<String>,
    complete: bool,
}

fn status(directory: &Path, deadline: Instant) -> Option<Status> {
    let mut child = Command::new("git")
        .args([
            "--no-optional-locks",
            "status",
            "--porcelain=v2",
            "--branch",
            "-z",
            "--untracked-files=all",
        ])
        .current_dir(directory)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let output = child.stdout.take()?;
    let (bytes, finished) = std::thread::scope(|scope| {
        let reader = scope.spawn(move || {
            let mut bytes = Vec::new();
            let read = output.take(STATUS_BYTES).read_to_end(&mut bytes);
            read.is_ok().then_some(bytes)
        });
        while !reader.is_finished() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(2));
        }
        let finished = reader.is_finished();
        if !finished {
            let _ = child.kill();
        }
        (reader.join().ok().flatten(), finished)
    });
    let bytes = bytes?;
    let complete = finished && (bytes.len() as u64) < STATUS_BYTES;
    if !complete {
        let _ = child.kill();
    }
    let exited = child.wait().ok()?;
    if complete && !exited.success() {
        return None;
    }
    let mut records = bytes
        .split(|byte| *byte == 0)
        .map(|record| String::from_utf8_lossy(record).into_owned())
        .collect::<Vec<_>>();
    records.pop();
    Some(Status { records, complete })
}

struct Change<'a> {
    state: &'a str,
    path: &'a str,
}

impl Status {
    fn changes(&self) -> Vec<Change<'_>> {
        let mut records = self.records.iter();
        let mut changes = Vec::new();
        while let Some(record) = records.next() {
            let (kind, rest) = record.split_once(' ').unwrap_or((record, ""));
            let fields = match kind {
                "?" => {
                    changes.push(Change {
                        state: "??",
                        path: rest,
                    });
                    continue;
                }
                "1" => 8,
                "2" => {
                    records.next();
                    9
                }
                "u" => 10,
                _ => continue,
            };
            let mut parts = rest.splitn(fields, ' ');
            if let (Some(state), Some(path)) = (parts.next(), parts.last()) {
                changes.push(Change { state, path });
            }
        }
        changes
    }

    fn text(&self) -> String {
        let changes = self.changes();
        if self.complete && changes.is_empty() {
            return "git status: clean".to_owned();
        }
        let branch = self
            .records
            .iter()
            .find_map(|record| record.strip_prefix("# branch.head "))
            .unwrap_or("unknown");
        std::iter::once(format!("git status:\n## {branch}"))
            .chain(
                changes
                    .iter()
                    .map(|change| format!("{} {}", change.state.replace('.', " "), change.path)),
            )
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn revision(&self, directory: &Path, deadline: Instant) -> Option<String> {
        let changes = self.changes();
        if !self.complete || changes.len() > HASHED_FILES {
            return None;
        }
        let top = top_level(directory)?;
        let mut left = HASHED_BYTES;
        let mut parts = self.records.clone();
        for change in changes {
            if Instant::now() >= deadline {
                return None;
            }
            parts.push(content(&top.join(change.path), &mut left)?);
        }
        Some(sha256(&parts.join("\0")))
    }
}

fn top_level(directory: &Path) -> Option<PathBuf> {
    directory
        .ancestors()
        .find(|parent| parent.join(".git").exists())
        .map(Path::to_path_buf)
}

fn content(path: &Path, left: &mut u64) -> Option<String> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Some("absent".to_owned());
        }
        Err(_) => return None,
    };
    if metadata.is_symlink() {
        return Some(format!("link {}", fs::read_link(path).ok()?.display()));
    }
    if !metadata.is_file() || metadata.len() > *left {
        return None;
    }
    let mut bytes = Vec::new();
    fs::File::open(path)
        .ok()?
        .take(*left + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    *left = left.checked_sub(bytes.len() as u64)?;
    let digest = ring::digest::digest(&ring::digest::SHA256, &bytes);
    Some(
        digest
            .as_ref()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect(),
    )
}

fn listing(directory: &Path) -> Option<String> {
    let mut names = fs::read_dir(directory)
        .ok()?
        .take(SCANNED_ENTRIES + 1)
        .filter_map(Result::ok)
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect::<Vec<_>>();
    let total = if names.len() > SCANNED_ENTRIES {
        format!("more than {SCANNED_ENTRIES}")
    } else {
        names.len().to_string()
    };
    names.sort();
    names.truncate(LISTED_ENTRIES);
    Some(format!("workspace entries ({total}): {}", names.join(", ")))
}

fn bounded(text: String) -> Option<String> {
    let JsonValue::String(redacted) = redact_value(&JsonValue::String(text.into())) else {
        return None;
    };
    let mut text = redacted.to_utf8().ok()?;
    if text.len() > TEXT_BYTES {
        let end = (0..=TEXT_BYTES)
            .rev()
            .find(|end| text.is_char_boundary(*end))?;
        text.truncate(end);
        text.push_str("\n[truncated]");
    }
    (!text.is_empty()).then_some(text)
}
