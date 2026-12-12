use std::{
    io::{self, Write},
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
        let _ = io::copy(&mut io::stdin().lock(), &mut input);
        let _ = input.shutdown(std::net::Shutdown::Write);
    });
    io::copy(&mut stream, &mut io::stdout().lock())?;
    Ok(())
}
