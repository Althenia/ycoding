use super::{Error, roots};
use crate::resources::{agent::prompts, command, discovery::markdown};
use std::{
    fs,
    io::{self, ErrorKind, Write as _},
    path::{Path, PathBuf},
};
use ycoding_schema::{JsonValue, stringify_json};

const BACKUPS: &str = ".backups";
const KEPT_BACKUPS: usize = 10;
const COMMAND_SETTINGS: [&str; 3] = ["agent", "model", "subtask"];
const UNREADABLE: &str = "its frontmatter cannot be read";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Kind {
    Prompt,
    Role,
    Command,
    Family,
}

impl Kind {
    pub(super) fn mandatory(self) -> bool {
        matches!(self, Self::Prompt | Self::Role)
    }
}

pub(super) struct File {
    pub(super) kind: Kind,
    pub(super) path: String,
    template: &'static str,
}

impl File {
    fn new(kind: Kind, directory: &str, name: &str, template: &'static str) -> Self {
        Self {
            kind,
            path: format!("{directory}/{name}"),
            template,
        }
    }

    pub(super) fn seeded(&self) -> Result<String, Error> {
        let name = Path::new(&self.path);
        let id = name
            .file_stem()
            .and_then(|stem| stem.to_str())
            .expect("shipped file name");
        Ok(match self.kind {
            Kind::Command => self.template.into(),
            Kind::Role => {
                roots::mark_role(self.template, id).map_err(|cause| roots::io_error(name, cause))?
            }
            Kind::Prompt | Kind::Family => match self.template.strip_prefix("---\n") {
                Some(rest) => format!("---\nid: {id}\n{rest}"),
                None => format!("---\nid: {id}\n---\n{}", self.template),
            },
        })
    }

    fn refreshed(&self, existing: &str) -> Result<String, &'static str> {
        let parsed = markdown::parse(existing).map_err(|_| UNREADABLE)?;
        let front = existing
            .strip_suffix(parsed.content.as_str())
            .ok_or(UNREADABLE)?;
        if self.kind == Kind::Command {
            return command_with_settings(self.template, existing, front, &parsed);
        }
        if self.kind == Kind::Role && !prompts::is_builtin_role(&parsed.data) {
            return Err("your own agent under a built-in name, without `builtin_role: true`");
        }
        let body = markdown::parse(self.template)
            .map_err(|_| UNREADABLE)?
            .content;
        let separator = if front.is_empty() || front.ends_with('\n') {
            ""
        } else {
            "\n"
        };
        Ok(format!("{front}{separator}{body}"))
    }
}

pub(super) fn files() -> impl Iterator<Item = File> {
    let prompts_and_roles = prompts::SEEDS
        .iter()
        .map(|(name, template)| File::new(Kind::Prompt, "prompts", name, template))
        .chain(
            crate::session::generate::SYSTEM_PROMPT_SEEDS
                .iter()
                .map(|(name, template)| {
                    let kind = if *name == "base.md" {
                        Kind::Prompt
                    } else {
                        Kind::Family
                    };
                    File::new(kind, "prompts", name, template)
                }),
        )
        .chain(
            prompts::ROLE_SEEDS
                .iter()
                .map(|(name, template)| File::new(Kind::Role, "agents", name, template)),
        );
    prompts_and_roles.chain(
        command::SHIPPED
            .iter()
            .filter(|(name, _)| !cfg!(windows) || !name.contains(':'))
            .map(|(name, template)| File::new(Kind::Command, "commands", name, template)),
    )
}

fn command_with_settings(
    template: &str,
    existing: &str,
    front: &str,
    parsed: &markdown::Markdown,
) -> Result<String, &'static str> {
    let JsonValue::Object(fields) = parsed.data.json().map_err(|_| UNREADABLE)? else {
        return Err(UNREADABLE);
    };
    let mut settings = String::new();
    for key in COMMAND_SETTINGS {
        let Some(value) = fields.get(&key.into()) else {
            continue;
        };
        let raw = setting_lines(front, key);
        if raw.is_empty() {
            settings.push_str(&format!("{key}: {}\n", stringify_json(value)));
        } else {
            settings.push_str(&raw);
        }
    }
    if settings.is_empty() {
        return Ok(template.into());
    }
    let template_front = template
        .strip_prefix("---\n")
        .and_then(|rest| rest.split_once("\n---"));
    let Some((header, body)) = template_front else {
        return Ok(format!("---\n{settings}---\n{template}"));
    };
    if without_settings(existing, front.len()) == template {
        return Ok(existing.into());
    }
    let header = COMMAND_SETTINGS
        .iter()
        .filter(|key| fields.get(&(**key).into()).is_some())
        .fold(format!("{header}\n"), |header, key| {
            header.replacen(&setting_lines(&header, key), "", 1)
        });
    Ok(format!("---\n{header}{settings}---{body}"))
}

fn setting_lines(front: &str, key: &str) -> String {
    let mut lines = front.split_inclusive('\n');
    let Some(first) = lines.find(|line| {
        line.strip_prefix(key)
            .is_some_and(|rest| rest.starts_with(':'))
    }) else {
        return String::new();
    };
    std::iter::once(first)
        .chain(lines.take_while(|line| line.starts_with(' ')))
        .collect()
}

fn without_settings(existing: &str, front: usize) -> String {
    let (front, body) = existing.split_at(front);
    let settings = COMMAND_SETTINGS.map(|key| setting_lines(front, key));
    let front = settings
        .iter()
        .filter(|lines| !lines.is_empty())
        .fold(front.to_owned(), |front, lines| {
            front.replacen(lines, "", 1)
        });
    front + body
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Action {
    Added,
    Updated,
    Restored,
    Removed,
    Kept(&'static str),
}

#[derive(Debug)]
pub struct Report {
    pub changes: Vec<(Action, String)>,
    pub current: usize,
    pub backup: Option<PathBuf>,
    pub saved_edits: Option<PathBuf>,
}

struct Change {
    path: String,
    before: Option<Vec<u8>>,
    after: Option<Vec<u8>>,
}

pub fn update(config: &Path, check: bool) -> Result<Report, Error> {
    let (changes, report) = plan(config)?;
    if check || changes.is_empty() {
        return Ok(report);
    }
    let _lock = lock(config)?;
    let (changes, mut report) = plan(config)?;
    if changes.is_empty() {
        return Ok(report);
    }
    let backup = create_backup(config, &changes)?;
    if let Err(error) = apply(config, &changes) {
        if error.rolled_back {
            let _ = fs::remove_dir_all(&backup);
        }
        return Err(error.error);
    }
    prune_backups(&config.join(BACKUPS));
    report.backup = Some(backup);
    Ok(report)
}

pub fn restore(config: &Path) -> Result<Report, Error> {
    let root = config.join(BACKUPS);
    let Some(backup) = backups(&root)?.pop() else {
        return Err(message(&root, "There is no update to restore".into()));
    };
    let _lock = lock(config)?;
    let manifest_path = backup.join("manifest");
    let manifest = fs::read_to_string(&manifest_path)
        .map_err(|cause| roots::io_error(&manifest_path, cause))?;
    let mut report = Report {
        changes: Vec::new(),
        current: 0,
        backup: Some(backup.clone()),
        saved_edits: None,
    };
    let mut changes = Vec::new();
    let mut edits = Vec::new();
    for line in manifest.lines() {
        let Some((action, path)) = line.split_once(' ') else {
            continue;
        };
        if !files().any(|file| file.path == path) {
            continue;
        }
        let current = read(config, path)?;
        let written = read_optional(&backup.join("written").join(path))?;
        if action == "added" {
            match current {
                None => report.current += 1,
                Some(current) if Some(&current) == written.as_ref() => {
                    report.changes.push((Action::Removed, path.into()));
                    changes.push(Change {
                        path: path.into(),
                        before: Some(current),
                        after: None,
                    });
                }
                Some(_) => report
                    .changes
                    .push((Action::Kept("edited since the update"), path.into())),
            }
            continue;
        }
        let previous = read_optional(&backup.join("files").join(path))?
            .ok_or_else(|| message(&backup, format!("The backup has no copy of {path}")))?;
        if current.as_ref() == Some(&previous) {
            report.current += 1;
            continue;
        }
        if let Some(edited) = current.as_ref()
            && Some(edited) != written.as_ref()
        {
            edits.push((path.to_owned(), edited.clone()));
        }
        report.changes.push((Action::Restored, path.into()));
        changes.push(Change {
            path: path.into(),
            before: current,
            after: Some(previous),
        });
    }
    if !edits.is_empty() {
        let directory = unique_directory(&backup, &format!("edited-{}", timestamp()))?;
        for (path, content) in edits {
            write_new(&directory.join(path), &content)?;
        }
        report.saved_edits = Some(directory);
    }
    apply(config, &changes).map_err(|error| error.error)?;
    Ok(report)
}

fn plan(config: &Path) -> Result<(Vec<Change>, Report), Error> {
    let mut changes = Vec::new();
    let mut report = Report {
        changes: Vec::new(),
        current: 0,
        backup: None,
        saved_edits: None,
    };
    for file in files() {
        let Some(existing) = read(config, &file.path)? else {
            if file.kind == Kind::Family {
                continue;
            }
            report.changes.push((Action::Added, file.path.clone()));
            changes.push(Change {
                after: Some(file.seeded()?.into_bytes()),
                path: file.path,
                before: None,
            });
            continue;
        };
        let refreshed = str::from_utf8(&existing)
            .map_err(|_| "it is not UTF-8 text")
            .and_then(|text| file.refreshed(text));
        match refreshed {
            Err(reason) => report.changes.push((Action::Kept(reason), file.path)),
            Ok(content) if content.as_bytes() == existing => report.current += 1,
            Ok(content) => {
                report.changes.push((Action::Updated, file.path.clone()));
                changes.push(Change {
                    path: file.path,
                    before: Some(existing),
                    after: Some(content.into_bytes()),
                });
            }
        }
    }
    Ok((changes, report))
}

fn read(config: &Path, relative: &str) -> Result<Option<Vec<u8>>, Error> {
    let path = config.join(relative);
    for part in [path.parent().expect("shipped file directory"), &path] {
        refuse_symlink(part)?;
    }
    read_optional(&path)
}

fn refuse_symlink(path: &Path) -> Result<(), Error> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_symlink() => Err(message(
            path,
            format!("Refusing to change the symbolic link {}", path.display()),
        )),
        Err(cause) if cause.kind() != ErrorKind::NotFound => Err(roots::io_error(path, cause)),
        _ => Ok(()),
    }
}

fn read_optional(path: &Path) -> Result<Option<Vec<u8>>, Error> {
    match fs::read(path) {
        Ok(content) => Ok(Some(content)),
        Err(cause) if cause.kind() == ErrorKind::NotFound => Ok(None),
        Err(cause) => Err(roots::io_error(path, cause)),
    }
}

struct Failed {
    error: Error,
    rolled_back: bool,
}

fn apply(config: &Path, changes: &[Change]) -> Result<(), Failed> {
    for (index, change) in changes.iter().enumerate() {
        let path = config.join(&change.path);
        let Err(cause) = put(&path, change.after.as_deref()) else {
            continue;
        };
        let rolled_back = changes[..index]
            .iter()
            .rev()
            .map(|change| put(&config.join(&change.path), change.before.as_deref()))
            .filter(Result::is_err)
            .count()
            == 0;
        let outcome = if rolled_back {
            "Nothing was changed."
        } else {
            "Some files could not be put back; run `ycoding config restore`."
        };
        return Err(Failed {
            error: message(
                &path,
                format!("Cannot write {}: {cause}. {outcome}", path.display()),
            ),
            rolled_back,
        });
    }
    Ok(())
}

fn put(path: &Path, content: Option<&[u8]>) -> io::Result<()> {
    let Some(content) = content else {
        return fs::remove_file(path);
    };
    let parent = path.parent().ok_or(ErrorKind::InvalidInput)?;
    fs::create_dir_all(parent)?;
    let temporary = parent.join(format!(".update-{}.tmp", std::process::id()));
    let written = (|| {
        let mut file = fs::File::create(&temporary)?;
        file.write_all(content)?;
        match fs::metadata(path) {
            Ok(metadata) => file.set_permissions(metadata.permissions())?,
            Err(cause) if cause.kind() == ErrorKind::NotFound => {}
            Err(cause) => return Err(cause),
        }
        file.sync_all()?;
        fs::rename(&temporary, path)
    })();
    if written.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    written
}

fn private_directory(path: &Path) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(path)
}

fn lock(config: &Path) -> Result<fs::File, Error> {
    let root = config.join(BACKUPS);
    refuse_symlink(&root)?;
    fs::create_dir_all(config).map_err(|cause| roots::io_error(config, cause))?;
    match private_directory(&root) {
        Err(cause) if cause.kind() != ErrorKind::AlreadyExists => {
            return Err(roots::io_error(&root, cause));
        }
        _ => {}
    }
    let path = root.join("lock");
    let file = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&path)
        .map_err(|cause| roots::io_error(&path, cause))?;
    match file.try_lock() {
        Ok(()) => {
            let ignore = root.join(".gitignore");
            if read_optional(&ignore)?.is_none() {
                write_new(&ignore, b"*\n")?;
            }
            Ok(file)
        }
        Err(fs::TryLockError::WouldBlock) => Err(message(
            &path,
            "Another `ycoding config` command is running; try again when it finishes".into(),
        )),
        Err(fs::TryLockError::Error(cause)) => Err(roots::io_error(&path, cause)),
    }
}

fn timestamp() -> String {
    chrono::Local::now().format("%Y%m%d-%H%M%S").to_string()
}

fn unique_directory(parent: &Path, name: &str) -> Result<PathBuf, Error> {
    let mut path = parent.join(name);
    for serial in 2_u32.. {
        match private_directory(&path) {
            Ok(()) => break,
            Err(cause) if cause.kind() == ErrorKind::AlreadyExists => {
                path = parent.join(format!("{name}-{serial:02}"));
            }
            Err(cause) => return Err(roots::io_error(&path, cause)),
        }
    }
    Ok(path)
}

fn write_new(path: &Path, content: &[u8]) -> Result<(), Error> {
    put(path, Some(content)).map_err(|cause| roots::io_error(path, cause))
}

fn create_backup(config: &Path, changes: &[Change]) -> Result<PathBuf, Error> {
    let backup = unique_directory(&config.join(BACKUPS), &timestamp())?;
    let mut manifest = String::new();
    for change in changes {
        if let Some(before) = &change.before {
            write_new(&backup.join("files").join(&change.path), before)?;
        }
        if let Some(after) = &change.after {
            write_new(&backup.join("written").join(&change.path), after)?;
        }
        let action = if change.before.is_some() {
            "updated"
        } else {
            "added"
        };
        manifest.push_str(&format!("{action} {}\n", change.path));
    }
    write_new(&backup.join("manifest"), manifest.as_bytes())?;
    Ok(backup)
}

fn backups(root: &Path) -> Result<Vec<PathBuf>, Error> {
    refuse_symlink(root)?;
    let entries = match fs::read_dir(root) {
        Ok(entries) => entries,
        Err(cause) if cause.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(cause) => return Err(roots::io_error(root, cause)),
    };
    let mut backups = Vec::new();
    for entry in entries {
        let path = entry.map_err(|cause| roots::io_error(root, cause))?.path();
        if path.join("manifest").is_file() {
            backups.push(path);
        }
    }
    backups.sort();
    Ok(backups)
}

fn prune_backups(root: &Path) {
    let Ok(backups) = backups(root) else {
        return;
    };
    let excess = backups.len().saturating_sub(KEPT_BACKUPS);
    for backup in &backups[..excess] {
        if holds_saved_edits(backup) {
            continue;
        }
        if let Err(error) = fs::remove_dir_all(backup) {
            tracing::warn!(path = %backup.display(), %error, "Could not remove an old config backup");
        }
    }
}

fn holds_saved_edits(backup: &Path) -> bool {
    let Ok(entries) = fs::read_dir(backup) else {
        return true;
    };
    entries
        .flatten()
        .any(|entry| entry.file_name().to_string_lossy().starts_with("edited-"))
}

fn message(path: &Path, message: String) -> Error {
    Error {
        path: Some(path.into()),
        virtual_source: None,
        message,
        cause: None,
    }
}
