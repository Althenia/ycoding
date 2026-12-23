use std::{
    fs::{self, OpenOptions},
    io::{self, ErrorKind, Write},
    path::{Path, PathBuf},
    sync::{
        Mutex, PoisonError,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};

pub const FILE: &str = "integration-switches.json";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct State {
    pub plugins: bool,
    pub mcp_servers: bool,
}

#[derive(Debug)]
pub struct Switches {
    path: Option<PathBuf>,
    plugins: AtomicBool,
    mcp_servers: AtomicBool,
    writing: Mutex<()>,
}

impl Default for Switches {
    fn default() -> Self {
        Self::with(None, true, true)
    }
}

impl Switches {
    pub fn open(path: PathBuf) -> Self {
        let state = read(&path);
        Self::with(Some(path), state.plugins, state.mcp_servers)
    }

    fn with(path: Option<PathBuf>, plugins: bool, mcp_servers: bool) -> Self {
        Self {
            path,
            plugins: AtomicBool::new(plugins),
            mcp_servers: AtomicBool::new(mcp_servers),
            writing: Mutex::new(()),
        }
    }

    pub fn plugins(&self) -> bool {
        self.plugins.load(Ordering::Acquire)
    }

    pub fn mcp_servers(&self) -> bool {
        self.mcp_servers.load(Ordering::Acquire)
    }

    pub fn state(&self) -> State {
        State {
            plugins: self.plugins(),
            mcp_servers: self.mcp_servers(),
        }
    }

    pub fn change(
        &self,
        plugins: Option<bool>,
        mcp_servers: Option<bool>,
    ) -> io::Result<(State, State)> {
        let _writing = self.writing.lock().unwrap_or_else(PoisonError::into_inner);
        let before = self.state();
        let after = State {
            plugins: plugins.unwrap_or(before.plugins),
            mcp_servers: mcp_servers.unwrap_or(before.mcp_servers),
        };
        if let Some(path) = &self.path {
            write(path, after)?;
        }
        self.plugins.store(after.plugins, Ordering::Release);
        self.mcp_servers.store(after.mcp_servers, Ordering::Release);
        Ok((before, after))
    }
}

fn read(path: &Path) -> State {
    let off = State {
        plugins: false,
        mcp_servers: false,
    };
    match fs::read(path) {
        Ok(bytes) => serde_json::from_slice::<serde_json::Value>(&bytes)
            .ok()
            .and_then(|value| {
                Some(State {
                    plugins: value.get("plugins")?.as_bool()?,
                    mcp_servers: value.get("mcpServers")?.as_bool()?,
                })
            })
            .unwrap_or(off),
        Err(error) if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
            State {
                plugins: true,
                mcp_servers: true,
            }
        }
        Err(_) => off,
    }
}

fn write(path: &Path, state: State) -> io::Result<()> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let temporary = path.with_file_name(format!(
        ".{FILE}.{}.{}.tmp",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed),
    ));
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&temporary)?;
    let written = file
        .write_all(
            serde_json::json!({"plugins": state.plugins, "mcpServers": state.mcp_servers})
                .to_string()
                .as_bytes(),
        )
        .and_then(|()| file.sync_all());
    drop(file);
    let result = written.and_then(|()| fs::rename(&temporary, path));
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}
