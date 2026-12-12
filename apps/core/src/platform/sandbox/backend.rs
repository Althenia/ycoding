use crate::platform::process::{Command, ShellRoute};
use std::{
    io,
    path::{Path, PathBuf},
};

const TEMP_ROOTS: [&str; 6] = [
    "/tmp",
    "/private/tmp",
    "/var/tmp",
    "/private/var/tmp",
    "/var/folders",
    "/private/var/folders",
];
const SEATBELT: &str = "/usr/bin/sandbox-exec";
const BUBBLEWRAP: &str = "/usr/bin/bwrap";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Network {
    #[default]
    Deny,
    Allow,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Policy {
    pub writable: Vec<PathBuf>,
    pub network: Network,
}

impl Policy {
    pub fn new(roots: impl IntoIterator<Item = PathBuf>, network: Network) -> Self {
        let tmpdir = std::env::var_os("TMPDIR")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .and_then(|path| resolve(&path.components().collect::<PathBuf>()));
        let mut writable = roots
            .into_iter()
            .chain(TEMP_ROOTS.iter().map(PathBuf::from))
            .filter(|path| path.is_absolute())
            .filter_map(|path| std::fs::canonicalize(path).ok())
            .chain(tmpdir)
            .filter(|path| path.to_str().is_some())
            .collect::<Vec<_>>();
        writable.sort();
        writable.dedup();
        Self { writable, network }
    }
}

fn resolve(path: &Path) -> Option<PathBuf> {
    if let Ok(real) = std::fs::canonicalize(path) {
        return Some(real);
    }
    Some(resolve(path.parent()?)?.join(path.file_name()?))
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct Unavailable {
    pub message: String,
}

impl From<Unavailable> for io::Error {
    fn from(error: Unavailable) -> Self {
        io::Error::new(io::ErrorKind::Unsupported, error)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Backend {
    Seatbelt(PathBuf),
    Bubblewrap(PathBuf),
}

impl Backend {
    pub fn detect() -> Result<Self, Unavailable> {
        if cfg!(target_os = "macos") {
            return Path::new(SEATBELT)
                .is_file()
                .then(|| Self::Seatbelt(SEATBELT.into()))
                .ok_or_else(|| unavailable(format!("Sandboxed execution requires macOS Seatbelt ({SEATBELT}), which is not available on this system.")));
        }
        if cfg!(target_os = "linux") {
            return std::env::var_os("PATH")
                .iter()
                .flat_map(std::env::split_paths)
                .map(|dir| dir.join("bwrap"))
                .chain([PathBuf::from(BUBBLEWRAP)])
                .find(|path| path.is_absolute() && path.is_file())
                .map(Self::Bubblewrap)
                .ok_or_else(|| unavailable(format!("Sandboxed execution requires bubblewrap (bwrap), which was not found on PATH or at {BUBBLEWRAP}.")));
        }
        Err(unavailable(
            "Sandboxed execution is not supported on this platform.".into(),
        ))
    }

    pub fn confine(&self, command: Command, policy: &Policy) -> Result<Command, Unavailable> {
        let (wrapper, prefix) = match self {
            Self::Seatbelt(path) => (path, vec!["-p".into(), seatbelt_profile(policy)]),
            Self::Bubblewrap(path) => (path, bubblewrap_args(policy)),
        };
        Self::wrap(command, wrapper, prefix)
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn agent_shell(command: Command, policy: Option<&Policy>) -> io::Result<Command> {
        if !Path::new(SEATBELT).is_file() {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "macOS agent shells require Seatbelt for background-only control",
            ));
        }
        let mut profile = policy
            .map(seatbelt_profile)
            .unwrap_or_else(|| "(version 1)\n(allow default)\n".into());
        profile.push_str(concat!(
            "(deny appleevent-send)\n",
            "(deny process-exec (literal \"/usr/bin/osascript\") (literal \"/usr/bin/open\") (literal \"/usr/bin/shortcuts\") (literal \"/usr/bin/automator\"))\n",
        ));
        Self::wrap(command, Path::new(SEATBELT), vec!["-p".into(), profile]).map_err(Into::into)
    }

    fn wrap(
        mut command: Command,
        wrapper: &Path,
        prefix: Vec<String>,
    ) -> Result<Command, Unavailable> {
        let own = std::iter::once(command.program.as_str())
            .chain(command.args.iter().map(String::as_str))
            .collect::<Vec<_>>()
            .join(" ");
        if command.describe() != own {
            return Err(unavailable(
                "Sandboxed execution cannot confine a process pipeline.".into(),
            ));
        }
        let (program, args) = match command.shell.take() {
            Some(route) => (
                match route {
                    ShellRoute::Path(path) => path.to_string_lossy().into_owned(),
                    ShellRoute::System => "/bin/sh".into(),
                },
                vec!["-c".into(), own],
            ),
            None => (
                std::mem::take(&mut command.program),
                std::mem::take(&mut command.args),
            ),
        };
        command.program = wrapper.to_string_lossy().into_owned();
        command.args = prefix
            .into_iter()
            .chain(["--".into(), program])
            .chain(args)
            .collect();
        Ok(command)
    }
}

pub fn confine(command: Command, policy: &Policy) -> Result<Command, Unavailable> {
    Backend::detect()?.confine(command, policy)
}

fn unavailable(reason: String) -> Unavailable {
    Unavailable {
        message: format!(
            "{reason} Sandboxed mode runs a command unconfined only after an approved sandbox escalation; switch to Full Access to run commands without the sandbox."
        ),
    }
}

fn seatbelt_profile(policy: &Policy) -> String {
    let roots = policy
        .writable
        .iter()
        .filter_map(|path| path.to_str())
        .map(|path| format!(" (subpath \"{}\")", escape(path)))
        .collect::<String>();
    let network = match policy.network {
        Network::Allow => "",
        Network::Deny => concat!(
            "(deny network*)\n",
            "(allow network-outbound (remote ip \"localhost:*\"))\n",
            "(allow network-bind (local ip \"localhost:*\"))\n",
            "(allow network-inbound (local ip \"localhost:*\"))\n",
            "(allow network-outbound (remote unix-socket))\n",
            "(allow network-bind (local unix-socket))\n",
        ),
    };
    format!(
        concat!(
            "(version 1)\n",
            "(allow default)\n",
            "(deny file-write*)\n",
            "(allow file-write* (literal \"/dev/null\") (literal \"/dev/tty\") (literal \"/dev/ptmx\") ",
            "(regex #\"^/dev/ttys[0-9]+$\") (subpath \"/dev/fd\"){roots})\n",
            "{network}"
        ),
        roots = roots,
        network = network
    )
}

fn escape(path: &str) -> String {
    path.replace('\\', "\\\\").replace('"', "\\\"")
}

fn bubblewrap_args(policy: &Policy) -> Vec<String> {
    let base = [
        "--die-with-parent",
        "--unshare-pid",
        "--ro-bind",
        "/",
        "/",
        "--dev",
        "/dev",
        "--proc",
        "/proc",
    ];
    let network = match policy.network {
        Network::Deny => &["--unshare-net"][..],
        Network::Allow => &[],
    };
    base.iter()
        .chain(network)
        .map(|arg| arg.to_string())
        .chain(
            policy
                .writable
                .iter()
                .filter(|path| path.exists())
                .filter_map(|path| path.to_str())
                .flat_map(|path| ["--bind".into(), path.into(), path.into()]),
        )
        .collect()
}
