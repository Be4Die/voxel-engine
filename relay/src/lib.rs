//! A rendezvous service for two outbound WebSockets. The application opens
//! the WebSockets itself, including any TLS and proxy settings. No account,
//! gameplay protocol, listener address or world database is required here.
//!
//! Allocate a random route for each invitation. An idle host calls [offer]
//! then [Offer::wait]. The guest calls [join]. Once paired, both endpoints
//! have their original WebSocket and may exchange opaque binary messages.
//! Route IDs only address sockets. Authenticate peers in your application.
use futures_util::{SinkExt, StreamExt};
use std::io::{self, Error, ErrorKind};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    time::{Duration, timeout},
};
use tokio_tungstenite::{
    WebSocketStream,
    tungstenite::{Message, protocol::WebSocketConfig},
};

mod router;
pub use router::{Config, serve};

/// A route is consumed by a single pair. Re-offer to accept another player.
pub type Route = [u8; 16];
pub const MAX_FRAME: usize = 65_535;
const VERSION: [u8; 3] = *b"VR\x01";
const OFFER: u8 = 0;
const JOIN: u8 = 1;
const WAITING: u8 = 0;
const PAIRED: u8 = 1;
const MISSING: u8 = 2;
const REJECTED: u8 = 3;
const TIMEOUT: Duration = Duration::from_secs(8);
const DEAD: Duration = Duration::from_secs(70);

/// Apply the same frame and aggregate limits at relay, host and guest.
pub fn socket_config() -> WebSocketConfig {
    WebSocketConfig::default()
        .read_buffer_size(8192)
        .write_buffer_size(8192)
        .max_write_buffer_size(2 * MAX_FRAME + 8192)
        .max_frame_size(Some(MAX_FRAME))
        .max_message_size(Some(MAX_FRAME))
}

fn host_key_valid(key: &[u8]) -> bool {
    (16..=128).contains(&key.len()) && key.iter().all(u8::is_ascii_graphic)
}

fn invalid() -> Error {
    Error::new(ErrorKind::InvalidData, "invalid rendezvous frame")
}

fn request(kind: u8, route: Route, access: Option<&str>) -> io::Result<Message> {
    let mut data = VERSION.to_vec();
    data.push(kind);
    data.extend(route);
    if let Some(key) = access {
        if !host_key_valid(key.as_bytes()) {
            return Err(Error::new(
                ErrorKind::InvalidInput,
                "invalid relay access key",
            ));
        }
        data.extend(key.as_bytes());
    }
    Ok(Message::Binary(data.into()))
}

async fn send<S: AsyncRead + AsyncWrite + Unpin>(
    socket: &mut WebSocketStream<S>,
    message: Message,
) -> io::Result<()> {
    timeout(TIMEOUT, socket.send(message))
        .await?
        .map_err(Error::other)
}

async fn expect<S: AsyncRead + AsyncWrite + Unpin>(
    socket: &mut WebSocketStream<S>,
    want: u8,
) -> io::Result<()> {
    loop {
        match timeout(DEAD, socket.next())
            .await?
            .transpose()
            .map_err(Error::other)?
        {
            Some(Message::Ping(_)) => timeout(TIMEOUT, socket.flush())
                .await?
                .map_err(Error::other)?,
            Some(Message::Pong(_)) => {}
            Some(Message::Binary(data)) => {
                return match &data[..] {
                    [n] if *n == want => Ok(()),
                    [MISSING] => Err(Error::new(ErrorKind::NotFound, "no waiting host")),
                    [REJECTED] => Err(Error::new(
                        ErrorKind::PermissionDenied,
                        "relay declined connection",
                    )),
                    _ => Err(invalid()),
                };
            }
            _ => {
                return Err(Error::new(
                    ErrorKind::ConnectionAborted,
                    "relay disconnected",
                ));
            }
        }
    }
}

pub struct Offer<S>(WebSocketStream<S>);

/// Register a host socket. The optional key is for the relay operator, and
/// should only be supplied over TLS or a trusted loopback connection.
pub async fn offer<S: AsyncRead + AsyncWrite + Unpin>(
    mut socket: WebSocketStream<S>,
    route: Route,
    access: Option<&str>,
) -> io::Result<Offer<S>> {
    send(&mut socket, request(OFFER, route, access)?).await?;
    timeout(TIMEOUT, expect(&mut socket, WAITING)).await??;
    Ok(Offer(socket))
}

impl<S: AsyncRead + AsyncWrite + Unpin> Offer<S> {
    /// A waiting offer keeps its connection alive. Drop to stop listening.
    pub async fn wait(mut self) -> io::Result<WebSocketStream<S>> {
        expect(&mut self.0, PAIRED).await?;
        Ok(self.0)
    }
}

/// Join one waiting host. A temporary vacancy while the host registers its
/// next offer returns [ErrorKind::NotFound]. Redial to retry.
pub async fn join<S: AsyncRead + AsyncWrite + Unpin>(
    mut socket: WebSocketStream<S>,
    route: Route,
) -> io::Result<WebSocketStream<S>> {
    send(&mut socket, request(JOIN, route, None)?).await?;
    timeout(TIMEOUT, expect(&mut socket, PAIRED)).await??;
    Ok(socket)
}
