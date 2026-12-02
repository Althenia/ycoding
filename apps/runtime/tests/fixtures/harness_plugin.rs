use std::{env, fs, io::ErrorKind, net::TcpStream};

fn main() {
    assert_eq!(env::args().nth(1).as_deref(), Some("init"));
    assert!(env::vars_os().next().is_none());
    assert!(!std::path::Path::new("/etc/passwd").exists());
    assert!(fs::write("/unexpected-write", b"denied").is_err());
    let error = TcpStream::connect("127.0.0.1:9").unwrap_err();
    assert_eq!(error.kind(), ErrorKind::PermissionDenied);
}
