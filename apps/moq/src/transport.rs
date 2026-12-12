use bytes::{Buf, Bytes};
use std::{fmt, future::Future};

pub trait TransportError: fmt::Debug + fmt::Display + Send + Sync + 'static {
    fn session_error(&self) -> Option<(u32, String)>;
    fn stream_error(&self) -> Option<u32>;
}

pub trait TransportSendStream: Send + 'static {
    type Error: TransportError;

    fn write(&mut self, buf: &[u8]) -> impl Future<Output = Result<usize, Self::Error>> + Send;
    fn write_buf<B: Buf + Send>(
        &mut self,
        buf: &mut B,
    ) -> impl Future<Output = Result<usize, Self::Error>> + Send;
    fn write_all(
        &mut self,
        mut buf: &[u8],
    ) -> impl Future<Output = Result<(), Self::Error>> + Send {
        async move {
            while !buf.is_empty() {
                let written = self.write(buf).await?;
                if written == 0 {
                    break;
                }
                buf = &buf[written..];
            }
            Ok(())
        }
    }
    fn write_chunk(
        &mut self,
        mut buf: Bytes,
    ) -> impl Future<Output = Result<(), Self::Error>> + Send {
        async move {
            while buf.has_remaining() {
                let written = self.write_buf(&mut buf).await?;
                if written == 0 {
                    break;
                }
            }
            Ok(())
        }
    }
    fn set_priority(&mut self, order: u8);
    fn finish(&mut self) -> Result<(), Self::Error>;
    fn reset(&mut self, code: u32);
    fn closed(&mut self) -> impl Future<Output = Result<(), Self::Error>> + Send;
}

pub trait TransportRecvStream: Send + 'static {
    type Error: TransportError;

    fn read_chunk(
        &mut self,
        max: usize,
    ) -> impl Future<Output = Result<Option<Bytes>, Self::Error>> + Send;
    fn stop(&mut self, code: u32);
    fn closed(&mut self) -> impl Future<Output = Result<(), Self::Error>> + Send;
}

pub trait TransportSession: Clone + Send + Sync + 'static {
    type SendStream: TransportSendStream<Error = Self::Error>;
    type RecvStream: TransportRecvStream<Error = Self::Error>;
    type Error: TransportError;

    fn open_bi(
        &self,
    ) -> impl Future<Output = Result<(Self::SendStream, Self::RecvStream), Self::Error>> + Send;
    fn open_uni(&self) -> impl Future<Output = Result<Self::SendStream, Self::Error>> + Send;
    fn accept_bi(
        &self,
    ) -> impl Future<Output = Result<(Self::SendStream, Self::RecvStream), Self::Error>> + Send;
    fn accept_uni(&self) -> impl Future<Output = Result<Self::RecvStream, Self::Error>> + Send;
    fn close(&self, code: u32, reason: &str);
    fn closed(&self) -> impl Future<Output = Self::Error> + Send;
}
