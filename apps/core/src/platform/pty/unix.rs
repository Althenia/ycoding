use crate::platform::process::{
    Command, KillOptions,
    tree::{Group, Owned},
};
use compio::runtime::fd::PollFd;
use std::{
    fs::File,
    io::{self, Read, Write},
    os::fd::{AsRawFd, FromRawFd},
    process::Stdio,
    sync::Arc,
};

pub struct Terminal(File);
pub(crate) struct Reader(PollFd<File>);
pub(crate) struct Writer(PollFd<File>);
pub struct Native {
    pub pid: u32,
    pub terminal: Arc<Terminal>,
    child: Owned,
    group: Group,
}

pub async fn spawn(command: Command, cols: u16, rows: u16) -> io::Result<Native> {
    let system = command.system.clone();
    let mut master = -1;
    let mut slave = -1;
    let mut size = libc::winsize {
        ws_row: rows,
        ws_col: cols,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    if unsafe {
        libc::openpty(
            &mut master,
            &mut slave,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            // Darwin requires a mutable pointer; Linux accepts a const pointer.
            &raw mut size,
        )
    } != 0
    {
        return Err(io::Error::last_os_error());
    }
    let master = unsafe { File::from_raw_fd(master) };
    let slave = unsafe { File::from_raw_fd(slave) };
    for fd in [master.as_raw_fd(), slave.as_raw_fd()] {
        if unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) } == -1 {
            return Err(io::Error::last_os_error());
        }
    }
    if unsafe { libc::fcntl(master.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK) } == -1 {
        return Err(io::Error::last_os_error());
    }
    let terminal = Arc::new(Terminal(master));
    let mut cmd = compio::process::Command::new(&command.program);
    if !command.extend_env {
        cmd.env_clear();
    }
    cmd.args(command.args).envs(command.env);
    if let Some(cwd) = command.cwd {
        cmd.current_dir(cwd);
    }
    let _ = cmd.stdin(Stdio::from(slave.try_clone()?));
    let _ = cmd.stdout(Stdio::from(slave.try_clone()?));
    let _ = cmd.stderr(Stdio::from(slave));
    unsafe {
        cmd.pre_exec(|| {
            if libc::setsid() == -1 {
                return Err(io::Error::last_os_error());
            }
            if libc::ioctl(0, libc::TIOCSCTTY as _, 0) == -1 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let child = Owned::new(cmd.spawn()?, true);
    let pid = child
        .id()
        .ok_or_else(|| io::Error::other("PTY spawn returned no process ID"))?;
    let group = Group::new(system, pid, true).await;
    Ok(Native {
        pid,
        child,
        group,
        terminal,
    })
}
impl Terminal {
    pub(crate) fn reader(&self) -> io::Result<Reader> {
        Ok(Reader(PollFd::new(self.0.try_clone()?)?))
    }
    pub(crate) fn writer(&self) -> io::Result<Writer> {
        Ok(Writer(PollFd::new(self.0.try_clone()?)?))
    }
    pub fn resize(&self, cols: u16, rows: u16) -> io::Result<()> {
        let size = libc::winsize {
            ws_row: rows,
            ws_col: cols,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        if unsafe { libc::ioctl(self.0.as_raw_fd(), libc::TIOCSWINSZ as _, &size) } == -1 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}
impl Reader {
    pub async fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        loop {
            match (&*self.0).read(bytes) {
                Err(error) if error.raw_os_error() == Some(libc::EIO) => return Ok(0),
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    self.0.read_ready().await?;
                }
                result => return result,
            }
        }
    }
}
impl Writer {
    pub async fn write(&mut self, mut bytes: &[u8]) -> io::Result<()> {
        while !bytes.is_empty() {
            match (&*self.0).write(bytes) {
                Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
                Ok(count) => bytes = &bytes[count..],
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    self.0.write_ready().await?;
                    // Closed readiness is sticky; retrying a backpressured PTY would spin forever.
                    let mut pfd = libc::pollfd {
                        fd: self.0.as_raw_fd(),
                        events: libc::POLLOUT,
                        revents: 0,
                    };
                    if unsafe { libc::poll(&mut pfd, 1, 0) } > 0
                        && (pfd.revents & (libc::POLLHUP | libc::POLLERR | libc::POLLNVAL)) != 0
                    {
                        return Err(io::Error::new(
                            io::ErrorKind::BrokenPipe,
                            "PTY input is closed",
                        ));
                    }
                }
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }
}
impl Native {
    pub async fn finish(&mut self) -> io::Result<()> {
        Ok(())
    }
    pub async fn wait(&mut self) -> io::Result<i32> {
        use std::os::unix::process::ExitStatusExt;
        let status = self.child.wait().await?;
        Ok(status
            .code()
            .unwrap_or_else(|| 128 + status.signal().unwrap_or(0)))
    }
    pub async fn kill(&mut self) -> io::Result<i32> {
        use std::os::unix::process::ExitStatusExt;
        self.group
            .stop(KillOptions {
                force_kill_after: Some(std::time::Duration::from_secs(3)),
                ..Default::default()
            })
            .await?;
        let status = self.child.wait().await?;
        Ok(status
            .code()
            .unwrap_or_else(|| 128 + status.signal().unwrap_or(0)))
    }
}
