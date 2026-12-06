use native_executor::{native::Native, server::serve};
use std::{
    env, io,
    path::{Path, PathBuf},
    sync::Arc,
};

const USAGE: &str = "native-executor [app-server] --registration PATH --workspace DIRECTORY [--listen stdio://|unix://ABSOLUTE_PATH]";

#[tokio::main]
async fn main() -> io::Result<()> {
    ycoding_crash::install(
        "native-executor",
        env!("CARGO_PKG_VERSION"),
        option_env!("YCODING_CHANNEL")
            .filter(|channel| !channel.is_empty())
            .unwrap_or("local"),
    );
    let mut args = env::args_os().skip(1).peekable();
    if args.peek().is_some_and(|s| s == "--help" || s == "-h") {
        println!("{USAGE}");
        return Ok(());
    }
    if args.peek().is_some_and(|s| s == "app-server") {
        args.next();
    }
    let mut registration = None;
    let mut workspace = None;
    let mut listen = None;
    while let Some(arg) = args.next() {
        let slot = match arg.to_str() {
            Some("--workspace") => &mut workspace,
            Some("--registration") => &mut registration,
            Some("--listen") => &mut listen,
            Some("--help" | "-h") => {
                println!("{USAGE}");
                return Ok(());
            }
            _ => return Err(io::Error::other(USAGE)),
        };
        if slot.is_some() {
            return Err(io::Error::other("Duplicate argument"));
        }
        *slot = Some(args.next().ok_or_else(|| io::Error::other(USAGE))?);
    }
    let registration = std::path::absolute(registration.ok_or_else(|| io::Error::other(USAGE))?)?;
    let home = registration
        .parent()
        .ok_or_else(|| io::Error::other(USAGE))?
        .to_owned();
    let workspace =
        PathBuf::from(workspace.ok_or_else(|| io::Error::other(USAGE))?).canonicalize()?;
    if !workspace.is_dir() || workspace.to_str().is_none() {
        return Err(io::Error::other("Workspace must be a UTF-8 directory"));
    }
    let listen = listen.unwrap_or_else(|| "stdio://".into());
    match listen.to_str() {
        Some("stdio://") => {
            serve(
                tokio::io::stdin(),
                tokio::io::stdout(),
                Arc::new(Native::new(registration, workspace.clone())),
                &workspace,
                home,
            )
            .await
        }
        #[cfg(unix)]
        Some(url) if url.starts_with("unix://") => {
            socket(Path::new(&url[7..]), &registration, &workspace, &home).await
        }
        _ => Err(io::Error::other(
            "Use stdio:// or unix://ABSOLUTE_PATH in a private directory",
        )),
    }
}

#[cfg(unix)]
async fn socket(path: &Path, registration: &Path, workspace: &Path, home: &Path) -> io::Result<()> {
    use std::os::unix::fs::{FileTypeExt, MetadataExt};
    struct SocketFile(PathBuf, (u64, u64));
    impl Drop for SocketFile {
        fn drop(&mut self) {
            if std::fs::symlink_metadata(&self.0)
                .is_ok_and(|m| m.file_type().is_socket() && (m.dev(), m.ino()) == self.1)
            {
                let _ = std::fs::remove_file(&self.0);
            }
        }
    }
    if !path.is_absolute() {
        return Err(io::Error::other("Socket path must be absolute"));
    }
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::other("Missing socket directory"))?;
    let dir = std::fs::symlink_metadata(parent)?;
    if !dir.is_dir() || dir.mode() & 0o077 != 0 {
        return Err(io::Error::other("Socket directory must be private (0700)"));
    }
    let listener = tokio::net::UnixListener::bind(path)?;
    let file = std::fs::symlink_metadata(path)?;
    let _owned = SocketFile(path.to_owned(), (file.dev(), file.ino()));
    if file.uid() != dir.uid() {
        return Err(io::Error::other("Socket directory has a different owner"));
    }
    eprintln!("Listening on the private app-server socket");
    let mut clients = tokio::task::JoinSet::new();
    let mut terminate = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    loop {
        tokio::select! {
            _=tokio::signal::ctrl_c()=>return Ok(()), _=terminate.recv()=>return Ok(()),
            Some(_)=clients.join_next(),if !clients.is_empty()=>{},
            next=listener.accept()=>{let(stream,_)=next?;if stream.peer_cred()?.uid()!=file.uid(){continue}
                let workspace=workspace.to_owned();let native=Arc::new(Native::new(registration.to_owned(),workspace.clone()));let home=home.to_owned();
                clients.spawn(async move{let(input,output)=stream.into_split();serve(input,output,native,&workspace,home).await});
            }
        }
    }
}
