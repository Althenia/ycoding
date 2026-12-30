use super::{
    protocol::{ClientJsonRpcMessage, RequestId, ServerJsonRpcMessage},
    session::Transport,
};
use crate::platform::process::{self, Chunk, Process, StreamKind};
use std::{collections::HashSet, future::Future, io, time::Duration};

const MAX_LINE_BYTES: usize = 8 * 1024 * 1024;

pub(crate) struct Stdio {
    process: Process,
    output: process::OutputReceiver,
    buffer: Vec<u8>,
    reads: HashSet<RequestId>,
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
            reads: HashSet::new(),
        })
    }
    pub(crate) fn pid(&self) -> u32 {
        self.process.pid()
    }
    pub(crate) fn control(&self) -> process::Control {
        self.process.control()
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
    let mut scan_offset = 0usize;
    loop {
        if let Some(rel) = buffer[scan_offset..].iter().position(|byte| *byte == b'\n') {
            let end = scan_offset + rel;
            if end >= max_bytes {
                buffer.clear();
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("MCP stdio message exceeds {max_bytes} byte limit"),
                ));
            }
            return Ok(Some(buffer.drain(..=end).collect()));
        }
        scan_offset = buffer.len();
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
        let newline_in_chunk = chunk.bytes.iter().position(|byte| *byte == b'\n');
        let line_segment = newline_in_chunk.map_or(chunk.bytes.len(), |end| end + 1);
        if buffer.len().saturating_add(line_segment) > max_bytes {
            buffer.clear();
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("MCP stdio message exceeds {max_bytes} byte limit"),
            ));
        }
        let prev_len = buffer.len();
        buffer.extend(chunk.bytes);
        if let Some(rel) = newline_in_chunk {
            let end = prev_len + rel;
            return Ok(Some(buffer.drain(..=end).collect()));
        }
        scan_offset = buffer.len();
    }
}

impl Transport for Stdio {
    type Error = io::Error;
    fn send(
        &mut self,
        message: ClientJsonRpcMessage,
    ) -> impl Future<Output = io::Result<()>> + Send + 'static {
        let control = self.process.control();
        if let ClientJsonRpcMessage::Request(request) = &message
            && request.method == "resources/read"
        {
            self.reads.insert(request.id.clone());
        } else if let Some(id) = super::transport::cancellation_request_id(&message) {
            self.reads.remove(&id);
        }
        let bytes = serde_json::to_vec(&message).map(|mut bytes| {
            bytes.push(b'\n');
            bytes
        });
        async move { control.write(bytes.map_err(io::Error::other)?).await }
    }
    async fn receive(&mut self) -> Option<ServerJsonRpcMessage> {
        loop {
            let limit = if self.reads.is_empty() {
                MAX_LINE_BYTES
            } else {
                super::skills::MAX_READ_FRAME
            };
            match read_line(&mut self.buffer, &self.output, limit).await {
                Ok(Some(line)) => match super::transport::server_message(&line) {
                    Ok(message) => {
                        let read = match &message {
                            ServerJsonRpcMessage::Response(response) => {
                                self.reads.remove(&response.id)
                            }
                            ServerJsonRpcMessage::Error(error) => {
                                if let Some(id) = &error.id {
                                    self.reads.remove(id);
                                }
                                false
                            }
                            _ => false,
                        };
                        if !read && line.len() > MAX_LINE_BYTES {
                            self.output.close();
                            return None;
                        }
                        return Some(message);
                    }
                    Err(error) => {
                        tracing::debug!(
                            %error,
                            bytes = line.len(),
                            "ignoring malformed MCP stdio stdout line"
                        );
                    }
                },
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
        let grace = Duration::from_secs(2);
        if !self.process.is_running() {
            self.process.reap_group(grace).await?;
        }
        self.process.shutdown(grace).await.map(|_| ())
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

    #[compio::test]
    async fn read_line_reassembles_fragmented_chunks_and_preserves_trailing_lines() {
        let (tx, rx) = async_channel::bounded(8);
        tx.send(Chunk {
            kind: StreamKind::Stdout,
            bytes: b"{\"a\":".to_vec(),
        })
        .await
        .unwrap();
        tx.send(Chunk {
            kind: StreamKind::Stdout,
            bytes: b"1}\n{\"b\":2}\n".to_vec(),
        })
        .await
        .unwrap();
        drop(tx);
        let mut buffer = Vec::new();
        assert_eq!(
            read_line(&mut buffer, &rx, 128).await.unwrap(),
            Some(b"{\"a\":1}\n".to_vec())
        );
        assert_eq!(
            read_line(&mut buffer, &rx, 128).await.unwrap(),
            Some(b"{\"b\":2}\n".to_vec())
        );
        assert_eq!(read_line(&mut buffer, &rx, 128).await.unwrap(), None);
    }
}
