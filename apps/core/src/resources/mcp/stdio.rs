use super::{
    protocol::{ClientJsonRpcMessage, ServerJsonRpcMessage},
    session::Transport,
};
use crate::platform::process::{self, Chunk, Process, StreamKind};
use std::{future::Future, io, time::Duration};

const MAX_LINE_BYTES: usize = 8 * 1024 * 1024;

pub(crate) struct Stdio {
    process: Process,
    output: process::OutputReceiver,
    buffer: Vec<u8>,
}

impl Stdio {
    pub(crate) async fn spawn(command: process::Command) -> io::Result<Self> {
        let mut process = process::spawn(command).await?;
        let output = process
            .take_output()
            .ok_or_else(|| io::Error::other("MCP process has no output pipe"))?;
        Ok(Self {
            process,
            output,
            buffer: Vec::new(),
        })
    }
    pub(crate) fn pid(&self) -> u32 {
        self.process.pid()
    }
}

trait ChunkSource {
    fn recv_chunk(&self) -> impl Future<Output = Option<Chunk>>;
}

impl ChunkSource for process::OutputReceiver {
    async fn recv_chunk(&self) -> Option<Chunk> {
        self.recv().await.ok()
    }
}

#[cfg(test)]
impl ChunkSource for async_channel::Receiver<Chunk> {
    async fn recv_chunk(&self) -> Option<Chunk> {
        self.recv().await.ok()
    }
}

async fn read_line(
    buffer: &mut Vec<u8>,
    output: &impl ChunkSource,
    max_bytes: usize,
) -> io::Result<Option<Vec<u8>>> {
    loop {
        if let Some(end) = buffer.iter().position(|byte| *byte == b'\n') {
            if end >= max_bytes {
                buffer.clear();
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("MCP stdio message exceeds {max_bytes} byte limit"),
                ));
            }
            return Ok(Some(buffer.drain(..=end).collect()));
        }
        if buffer.len() > max_bytes {
            buffer.clear();
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("MCP stdio message exceeds {max_bytes} byte limit"),
            ));
        }
        let Some(chunk) = output.recv_chunk().await else {
            return Ok(None);
        };
        if chunk.kind != StreamKind::Stdout {
            continue;
        }
        let line_segment = chunk
            .bytes
            .iter()
            .position(|byte| *byte == b'\n')
            .map_or(chunk.bytes.len(), |end| end + 1);
        if buffer.len().saturating_add(line_segment) > max_bytes {
            buffer.clear();
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("MCP stdio message exceeds {max_bytes} byte limit"),
            ));
        }
        buffer.extend(chunk.bytes);
    }
}

impl Transport for Stdio {
    type Error = io::Error;
    fn send(
        &mut self,
        message: ClientJsonRpcMessage,
    ) -> impl Future<Output = io::Result<()>> + Send + 'static {
        let control = self.process.control();
        let bytes = serde_json::to_vec(&message).map(|mut bytes| {
            bytes.push(b'\n');
            bytes
        });
        async move { control.write(bytes.map_err(io::Error::other)?).await }
    }
    async fn receive(&mut self) -> Option<ServerJsonRpcMessage> {
        loop {
            match read_line(&mut self.buffer, &self.output, MAX_LINE_BYTES).await {
                Ok(Some(line)) => {
                    if let Ok(message) = super::transport::server_message(&line) {
                        return Some(message);
                    }
                }
                Ok(None) => return None,
                Err(error) => {
                    tracing::warn!(%error, "MCP stdio transport closed after oversized message");
                    self.output.close();
                    return None;
                }
            }
        }
    }
    async fn close(&mut self) -> io::Result<()> {
        self.process
            .shutdown(Duration::from_secs(2))
            .await
            .map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[compio::test]
    async fn read_line_rejects_oversized_unterminated_chunks_and_clears_buffer() {
        let (tx, rx) = async_channel::bounded(4);
        tx.send(Chunk {
            kind: StreamKind::Stdout,
            bytes: vec![b'a'; 64],
        })
        .await
        .unwrap();
        tx.send(Chunk {
            kind: StreamKind::Stdout,
            bytes: vec![b'b'; 65],
        })
        .await
        .unwrap();
        let mut buffer = Vec::new();
        let error = read_line(&mut buffer, &rx, 128).await.unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert!(buffer.is_empty());
    }

    #[compio::test]
    async fn read_line_rejects_oversized_terminated_line_and_accepts_within_limit() {
        let (tx, rx) = async_channel::bounded(4);
        let mut exact = vec![b'x'; 127];
        exact.push(b'\n');
        tx.send(Chunk {
            kind: StreamKind::Stderr,
            bytes: vec![b'e'; 512],
        })
        .await
        .unwrap();
        tx.send(Chunk {
            kind: StreamKind::Stdout,
            bytes: exact.clone(),
        })
        .await
        .unwrap();
        let mut too_long = vec![b'y'; 128];
        too_long.push(b'\n');
        tx.send(Chunk {
            kind: StreamKind::Stdout,
            bytes: too_long,
        })
        .await
        .unwrap();
        let mut buffer = Vec::new();
        assert_eq!(read_line(&mut buffer, &rx, 128).await.unwrap(), Some(exact));
        let error = read_line(&mut buffer, &rx, 128).await.unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert!(buffer.is_empty());
    }
}
