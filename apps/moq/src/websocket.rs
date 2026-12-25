use crate::{
    Carrier, Error, Options, Side,
    compio_qmux::{QmuxError, QmuxSession, dial_qmux_request},
    session,
};
use compio_ws::tungstenite::{
    handshake::client::Request,
    http::{HeaderMap, header::SEC_WEBSOCKET_PROTOCOL},
};
use cyper_axum::ws::WebSocket;

pub use crate::compio_qmux::SUBPROTOCOL;

pub fn offers_subprotocol(headers: &HeaderMap) -> bool {
    let mut offered = headers.get_all(SEC_WEBSOCKET_PROTOCOL).iter();
    offered
        .next()
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.trim() == SUBPROTOCOL)
        && offered.next().is_none()
}

pub async fn accept_websocket(socket: WebSocket, cap: u64) -> Result<Carrier, Error> {
    accept_websocket_with_options(socket, Options::new(cap)).await
}

pub async fn accept_websocket_with_options(
    socket: WebSocket,
    options: Options,
) -> Result<Carrier, Error> {
    if socket.protocol().and_then(|value| value.to_str().ok()) != Some(SUBPROTOCOL) {
        return Err(Error::Subprotocol);
    }
    let session = QmuxSession::from_cyper_websocket(socket, Side::Responder);
    let (control, _) = session::server_setup(&session).await?;
    session::respond(session, control, options).await
}

pub async fn dial_websocket(request: Request, cap: u64) -> Result<Carrier, Error> {
    dial_websocket_with_options(request, Options::new(cap)).await
}

pub async fn dial_websocket_with_options(
    request: Request,
    options: Options,
) -> Result<Carrier, Error> {
    let session = dial_qmux_request(request).await.map_err(map_qmux_error)?;
    let pace = session.pace();
    let control = session::client_setup(&session, None).await?;
    let mut carrier = session::initiate(session, control, options).await?;
    carrier.pace = Some(pace);
    Ok(carrier)
}

fn map_qmux_error(error: QmuxError) -> Error {
    match error {
        QmuxError::HttpStatus(status) => Error::Status(status),
        QmuxError::Subprotocol => Error::Subprotocol,
        QmuxError::Tls(_) => Error::Tls,
        QmuxError::Io(kind) => Error::Io(kind),
        QmuxError::Session { code, .. } => Error::Closed(
            code.checked_sub(64)
                .and_then(|code| u16::try_from(code).ok()),
        ),
        other => Error::Transport(other.to_string()),
    }
}
