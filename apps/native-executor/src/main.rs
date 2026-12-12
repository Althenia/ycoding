use native_executor::{native::Native, server::serve};
#[cfg(unix)]
use std::path::Path;
use std::{env, io, path::PathBuf, sync::Arc};

const USAGE: &str = "native-executor [app-server] --registration PATH --workspace DIRECTORY [--listen stdio://|unix://ABSOLUTE_PATH]";

#[compio::main]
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
                compio::fs::stdin(),
                compio::fs::stdout(),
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
    let listener = compio::net::UnixListener::bind(path).await?;
    let file = std::fs::symlink_metadata(path)?;
    let _owned = SocketFile(path.to_owned(), (file.dev(), file.ino()));
    if file.uid() != dir.uid() {
        return Err(io::Error::other("Socket directory has a different owner"));
    }
    eprintln!("Listening on the private app-server socket");
    use futures_util::{FutureExt, StreamExt, stream::FuturesUnordered};
    let mut incoming = listener.incoming();
    let mut clients = FuturesUnordered::new();
    let (notify, triggered) = async_channel::bounded::<()>(1);
    let _handlers = ycoding_crash::signals::install(&[libc::SIGINT, libc::SIGTERM], move || {
        let _ = notify.try_send(());
    })?;
    let mut stopped = std::pin::pin!(triggered.recv().fuse());
    loop {
        futures_util::select! {
            _ = stopped => return Ok(()),
            _ = clients.select_next_some() => {},
            next = incoming.select_next_some() => {
                let stream = next?;
                if peer_uid(&stream)? != file.uid() {
                    continue;
                }
                let workspace = workspace.to_owned();
                let native = Arc::new(Native::new(registration.to_owned(), workspace.clone()));
                let home = home.to_owned();
                clients.push(compio::runtime::spawn(async move {
                    let (input, output) = stream.into_split();
                    serve(input, output, native, &workspace, home).await
                }));
            }
        }
    }
}

#[cfg(unix)]
fn peer_uid(stream: &compio::net::UnixStream) -> io::Result<libc::uid_t> {
    use std::os::unix::io::AsRawFd;
    #[cfg(any(
        target_os = "macos",
        target_os = "ios",
        target_os = "tvos",
        target_os = "watchos",
        target_os = "visionos",
        target_os = "freebsd",
        target_os = "dragonfly",
        target_os = "aix",
    ))]
    {
        let mut uid = std::mem::MaybeUninit::uninit();
        let mut gid = std::mem::MaybeUninit::uninit();
        if unsafe { libc::getpeereid(stream.as_raw_fd(), uid.as_mut_ptr(), gid.as_mut_ptr()) } == 0
        {
            Ok(unsafe { uid.assume_init() })
        } else {
            Err(io::Error::last_os_error())
        }
    }
    #[cfg(any(
        target_os = "linux",
        target_os = "android",
        target_os = "openbsd",
        target_os = "redox",
        target_os = "haiku",
        target_os = "cygwin",
    ))]
    {
        #[cfg(target_os = "openbsd")]
        use libc::sockpeercred as ucred;
        #[cfg(not(target_os = "openbsd"))]
        use libc::ucred;
        let mut cred = ucred {
            pid: 0,
            uid: 0,
            gid: 0,
        };
        let mut len = std::mem::size_of::<ucred>() as libc::socklen_t;
        let ret = unsafe {
            libc::getsockopt(
                stream.as_raw_fd(),
                libc::SOL_SOCKET,
                libc::SO_PEERCRED,
                (&raw mut cred).cast::<libc::c_void>(),
                &raw mut len,
            )
        };
        if ret == 0 && len as usize == std::mem::size_of::<ucred>() {
            Ok(cred.uid)
        } else {
            Err(io::Error::last_os_error())
        }
    }
    #[cfg(target_os = "netbsd")]
    {
        let mut cred = libc::unpcbid {
            unp_pid: 0,
            unp_euid: 0,
            unp_egid: 0,
        };
        let mut len = std::mem::size_of::<libc::unpcbid>() as libc::socklen_t;
        let ret = unsafe {
            libc::getsockopt(
                stream.as_raw_fd(),
                libc::SOL_SOCKET,
                libc::LOCAL_PEEREID,
                (&raw mut cred).cast::<libc::c_void>(),
                &raw mut len,
            )
        };
        if ret == 0 && len as usize == std::mem::size_of::<libc::unpcbid>() {
            Ok(cred.unp_euid)
        } else {
            Err(io::Error::last_os_error())
        }
    }
    #[cfg(any(target_os = "solaris", target_os = "illumos"))]
    {
        let mut cred = std::ptr::null_mut();
        if unsafe { libc::getpeerucred(stream.as_raw_fd(), &raw mut cred) } == 0 {
            let uid = unsafe { libc::ucred_geteuid(cred) };
            unsafe { libc::ucred_free(cred) };
            Ok(uid)
        } else {
            Err(io::Error::last_os_error())
        }
    }
}
