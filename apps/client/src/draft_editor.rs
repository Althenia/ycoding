use std::{
    ffi::OsString,
    fs::OpenOptions,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    process::ExitStatus,
};

const LIMIT: usize = 1024 * 1024;

pub struct Draft {
    _temp: tempfile::TempDir,
    file: PathBuf,
    cwd: PathBuf,
    program: String,
    args: Vec<OsString>,
}

impl Draft {
    pub fn from_env(text: &str, cwd: &Path) -> io::Result<Option<Self>> {
        let command = ["VISUAL", "EDITOR"]
            .into_iter()
            .filter_map(|name| std::env::var(name).ok())
            .find(|value| !value.is_empty());
        command
            .map(|command| Self::new(text, cwd, &command))
            .transpose()
    }

    fn new(text: &str, cwd: &Path, command: &str) -> io::Result<Self> {
        if !cwd.is_absolute() || text.len() > LIMIT {
            return Err(io::Error::other("Invalid editor draft or working folder"));
        }
        let (program, mut args) = arguments(command)?;
        let temp = tempfile::Builder::new()
            .prefix("ycoding-draft-")
            .tempdir()?;
        let file = temp.path().join("draft.md");
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        options.open(&file)?.write_all(text.as_bytes())?;
        args.push(file.clone().into_os_string());
        Ok(Self {
            _temp: temp,
            file,
            cwd: cwd.into(),
            program,
            args,
        })
    }

    pub fn command(&self) -> std::process::Command {
        let mut command = std::process::Command::new(&self.program);
        command.args(&self.args).current_dir(&self.cwd);
        command
    }

    pub fn finish(self, status: ExitStatus) -> io::Result<String> {
        if !status.success() || !self.file.symlink_metadata()?.is_file() {
            return Err(io::Error::other(
                "The external editor did not finish successfully",
            ));
        }
        let mut text = String::new();
        std::fs::File::open(&self.file)?
            .take(LIMIT as u64 + 1)
            .read_to_string(&mut text)?;
        if text.len() > LIMIT {
            return Err(io::Error::other("The edited draft exceeds 1 MiB"));
        }
        Ok(text)
    }
}

fn arguments(command: &str) -> io::Result<(String, Vec<OsString>)> {
    let mut parts = Vec::new();
    let mut current = String::new();
    let mut quote = None;
    let mut escaped = false;
    let mut started = false;
    for ch in command.chars() {
        if escaped {
            current.push(ch);
            escaped = false;
        } else if ch == '\\' && quote != Some('\'') {
            escaped = true;
            started = true;
        } else if let Some(delimiter) = quote {
            if ch == delimiter {
                quote = None;
            } else {
                current.push(ch);
            }
        } else if matches!(ch, '\'' | '"') {
            quote = Some(ch);
            started = true;
        } else if ch.is_whitespace() {
            if started {
                parts.push(std::mem::take(&mut current));
                started = false;
            }
        } else {
            current.push(ch);
            started = true;
        }
    }
    if quote.is_some() || escaped || command.contains('\0') {
        return Err(io::Error::other("Invalid external editor command"));
    }
    if started {
        parts.push(current);
    }
    let mut parts = parts.into_iter();
    let program = parts
        .next()
        .filter(|name| !name.is_empty())
        .ok_or_else(|| io::Error::other("Missing external editor command"))?;
    Ok((program, parts.map(OsString::from).collect()))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::{fs::PermissionsExt, process::ExitStatusExt};

    #[test]
    fn draft_editor_keeps_quoted_arguments_accepts_empty_edits_and_cleans_up() {
        let cwd = Path::new("/");
        let draft = Draft::new(
            "original",
            cwd,
            "'/not/a real editor' --wait \"\" 'two words'",
        )
        .unwrap();
        let command = draft.command();
        assert_eq!(command.get_program(), "/not/a real editor");
        assert_eq!(command.get_current_dir(), Some(cwd));
        let args = command.get_args().collect::<Vec<_>>();
        assert_eq!(&args[..3], &["--wait", "", "two words"]);
        let path = PathBuf::from(args[3]);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "original");
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        std::fs::write(&path, "").unwrap();
        assert_eq!(draft.finish(ExitStatus::from_raw(0)).unwrap(), "");
        assert!(!path.parent().unwrap().exists());
        assert!(Draft::new("original", cwd, "editor 'unfinished").is_err());
        let failed = Draft::new("original", cwd, "editor").unwrap();
        let file = failed.file.clone();
        assert!(failed.finish(ExitStatus::from_raw(1 << 8)).is_err());
        assert!(!file.exists());
    }
}
