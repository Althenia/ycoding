use std::{
    io::{self, Read, Write},
    os::unix::net::UnixStream,
};

pub fn run() -> io::Result<()> {
    let path = std::env::var_os("YCODING_PROVIDER_MCP_SOCKET")
        .ok_or_else(|| io::Error::other("Missing bridge socket"))?;
    let capability = std::env::var("YCODING_PROVIDER_MCP_CAPABILITY").map_err(io::Error::other)?;
    if capability.len() != 64 || !capability.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(io::Error::other("Invalid bridge capability"));
    }
    let mut stream = UnixStream::connect(path)?;
    stream.write_all(capability.as_bytes())?;
    let mut input = stream.try_clone()?;
    std::thread::spawn(move || {
        let _ = forward(io::stdin().lock(), &mut input);
        let _ = input.shutdown(std::net::Shutdown::Write);
    });
    forward(&mut stream, io::stdout().lock())?;
    Ok(())
}

fn forward(mut from: impl Read, mut to: impl Write) -> io::Result<()> {
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = match from.read(&mut buffer) {
            Ok(0) => return Ok(()),
            Ok(read) => read,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        };
        to.write_all(&buffer[..read])?;
        to.flush()?;
    }
}
