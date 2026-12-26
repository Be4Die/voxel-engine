//! Binary WebSocket transport. Each peer has a bounded queue and independent
//! deadlines. The simulation owns game state and never awaits socket I/O.
use futures_util::{SinkExt, StreamExt};
use std::{io, sync::Arc};
use tokio::{
    net::TcpListener,
    sync::{Semaphore, mpsc},
    time::{Duration, timeout},
};
use tokio_tungstenite::{
    accept_async_with_config,
    tungstenite::{Message, protocol::WebSocketConfig},
};
pub type Peer = u64;
pub type Sender = mpsc::Sender<Vec<u8>>;
pub enum Event {
    Connected(Peer, Sender),
    Packet(Peer, Vec<u8>),
    Disconnected(Peer),
}
/// The local in-process server uses no socket. Dedicated servers may opt into
/// TLS using their own certificate chain and matching private key.
#[derive(Clone)]
pub struct Tls {
    #[cfg(not(target_os = "android"))]
    acceptor: tokio_rustls::TlsAcceptor,
    #[cfg(target_os = "android")]
    never: std::convert::Infallible,
}
#[cfg(not(target_os = "android"))]
impl Tls {
    pub fn from_pem(cert: &std::path::Path, key: &std::path::Path) -> io::Result<Self> {
        use tokio_rustls::rustls::{
            ServerConfig,
            pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject},
        };
        let chain = CertificateDer::pem_file_iter(cert)
            .map_err(io::Error::other)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(io::Error::other)?;
        let key = PrivateKeyDer::from_pem_file(key).map_err(io::Error::other)?;
        let config = ServerConfig::builder_with_provider(Arc::new(
            tokio_rustls::rustls::crypto::aws_lc_rs::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .map_err(io::Error::other)?
        .with_no_client_auth()
        .with_single_cert(chain, key)
        .map_err(io::Error::other)?;
        Ok(Self {
            acceptor: Arc::new(config).into(),
        })
    }
}
pub async fn listen(
    socket: TcpListener,
    events: mpsc::Sender<Event>,
    max_peers: usize,
) -> io::Result<()> {
    listen_with_tls(socket, events, max_peers, None).await
}
pub async fn listen_with_tls(
    socket: TcpListener,
    events: mpsc::Sender<Event>,
    max_peers: usize,
    tls: Option<Tls>,
) -> io::Result<()> {
    let slots = Arc::new(Semaphore::new(max_peers));
    let mut counter = 0u64;
    loop {
        let (stream, _) = socket.accept().await?;
        let Ok(permit) = slots.clone().try_acquire_owned() else {
            continue;
        };
        let tx = events.clone();
        let tls = tls.clone();
        counter = counter.wrapping_add(1);
        let id = counter;
        tokio::spawn(async move {
            let _permit = permit;
            if stream.set_nodelay(true).is_err() {
                return;
            }
            if let Some(tls) = tls {
                #[cfg(not(target_os = "android"))]
                if let Ok(Ok(stream)) =
                    timeout(Duration::from_secs(8), tls.acceptor.accept(stream)).await
                {
                    let _ = serve(stream, id, &tx).await;
                }
                #[cfg(target_os = "android")]
                match tls.never {}
            } else {
                let _ = serve(stream, id, &tx).await;
            }
            let _ = tx.send(Event::Disconnected(id)).await;
        });
    }
}
async fn serve(
    stream: impl tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
    id: Peer,
    tx: &mpsc::Sender<Event>,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let config = WebSocketConfig::default()
        .max_message_size(Some(4096))
        .max_frame_size(Some(4096))
        .read_buffer_size(8192)
        .write_buffer_size(8192);
    let mut socket = timeout(
        Duration::from_secs(8),
        accept_async_with_config(stream, Some(config)),
    )
    .await??;
    let (writer, mut rx) = mpsc::channel(128);
    tx.send(Event::Connected(id, writer)).await?;
    let mut last = tokio::time::Instant::now();
    loop {
        tokio::select! {
            msg=socket.next()=>match msg.transpose()?{
                Some(Message::Binary(data))=>{
                    last=tokio::time::Instant::now();
                    tx.try_send(Event::Packet(id,data.to_vec()))?;
                }
                Some(Message::Ping(_))=>{timeout(Duration::from_secs(3),socket.flush()).await??;}
                Some(Message::Pong(_))=>{},
                _=>break,
            },
            data=rx.recv()=>{
                let Some(data)=data else{break};
                timeout(Duration::from_secs(5),socket.send(Message::Binary(data.into()))).await??;
            },
            _=tokio::time::sleep_until(last+Duration::from_secs(60))=>break,
        }
    }
    Ok(())
}
