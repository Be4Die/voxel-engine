//! Binary WebSocket transport. Each peer has a bounded queue and independent
//! deadlines. The simulation owns game state and never awaits socket I/O.
use futures_util::{SinkExt, StreamExt};
use std::{io, sync::Arc};
use tokio::{
    net::TcpListener,
    sync::{Semaphore, mpsc},
    task::JoinSet,
    time::{Duration, timeout},
};
use tokio_tungstenite::{
    accept_async_with_config,
    tungstenite::{Message, protocol::WebSocketConfig},
};
const CLOSE_TIMEOUT: Duration = Duration::from_millis(250);
const SHUTDOWN_TIMEOUT: Duration = Duration::from_millis(350);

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
/// Dropping the simulation's event receiver stops acceptance and closes
/// established sockets. All peers share one shutdown deadline.
pub async fn listen_with_tls(
    socket: TcpListener,
    events: mpsc::Sender<Event>,
    max_peers: usize,
    tls: Option<Tls>,
) -> io::Result<()> {
    let slots = Arc::new(Semaphore::new(max_peers));
    let mut counter = 0u64;
    let mut peers = JoinSet::new();
    loop {
        let (stream, _) = tokio::select! {
            biased;
            _ = events.closed() => break,
            Some(joined) = peers.join_next(), if !peers.is_empty() => {
                if let Err(e) = joined {
                    eprintln!("WebSocket handler failed: {e}");
                }
                continue;
            }
            accepted = socket.accept() => accepted?,
        };
        let Ok(permit) = slots.clone().try_acquire_owned() else {
            continue;
        };
        let tx = events.clone();
        let tls = tls.clone();
        counter = counter.wrapping_add(1);
        let id = counter;
        peers.spawn(async move {
            let _permit = permit;
            if stream.set_nodelay(true).is_err() {
                return;
            }
            if let Some(tls) = tls {
                #[cfg(not(target_os = "android"))]
                if let Ok(Ok(stream)) =
                    timeout(Duration::from_secs(8), tls.acceptor.accept(stream)).await
                    && let Err(e) = serve(stream, id, &tx).await
                    && std::env::var_os("ENGINE_TRACE_TRANSPORT").is_some()
                {
                    eprintln!("WebSocket {id} terminated: {e}");
                }
                #[cfg(target_os = "android")]
                match tls.never {}
            } else if let Err(e) = serve(stream, id, &tx).await
                && std::env::var_os("ENGINE_TRACE_TRANSPORT").is_some()
            {
                eprintln!("WebSocket {id} terminated: {e}");
            }
            let _ = tx.send(Event::Disconnected(id)).await;
        });
    }
    drop(socket);
    // A half-open TLS handshake or a stalled socket write must not hold
    // the listener open for the normal connection timeout.
    let drain = async {
        while let Some(joined) = peers.join_next().await {
            joined.map_err(io::Error::other)?;
        }
        Ok(())
    };
    match timeout(SHUTDOWN_TIMEOUT, drain).await {
        Ok(result) => result,
        Err(_) => {
            eprintln!(
                "WebSocket shutdown deadline reached, cancelling {} tasks",
                peers.len()
            );
            peers.shutdown().await;
            Ok(())
        }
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
    if tx.send(Event::Connected(id, writer)).await.is_err() {
        timeout(CLOSE_TIMEOUT, socket.close(None)).await??;
        return Ok(());
    }
    let mut last = tokio::time::Instant::now();
    let stopping = tx.closed();
    tokio::pin!(stopping);
    loop {
        tokio::select! {
            _ = &mut stopping => break,
            msg=socket.next()=>match msg.transpose()?{
                Some(Message::Binary(data))=>{
                    last=tokio::time::Instant::now();
                    // A burst during a save can saturate the shared inbox.
                    // Pause reads for this peer rather than disconnecting every
                    // sender in that burst. Retain at most one waiting packet.
                    let event=Event::Packet(id,data.to_vec());
                    match tx.try_send(event) {
                        Ok(())=>{},
                        Err(mpsc::error::TrySendError::Closed(_))=>break,
                        Err(mpsc::error::TrySendError::Full(event))=>{
                            if std::env::var_os("ENGINE_TRACE_TRANSPORT").is_some(){
                                eprintln!("peer {id}: waiting for simulation inbox");
                            }
                            if timeout(Duration::from_secs(2),tx.send(event)).await?.is_err() {
                                break;
                            }
                        }
                    }
                }
                Some(Message::Ping(_))=>{timeout(Duration::from_secs(3),socket.flush()).await??;}
                Some(Message::Pong(_))=>{},
                Some(Message::Close(_))=>{
                    // Tungstenite queues the reply when reading Close.
                    timeout(CLOSE_TIMEOUT,socket.flush()).await??;
                    return Ok(());
                }
                None=>return Ok(()),
                _=>break,
            },
            data=rx.recv()=>{
                let Some(data)=data else{break};
                timeout(Duration::from_secs(5),socket.send(Message::Binary(data.into()))).await??;
            },
            _=tokio::time::sleep_until(last+Duration::from_secs(60))=>break,
        }
    }
    timeout(CLOSE_TIMEOUT, async {
        socket.close(None).await?;
        // Drain commands already in transit until the peer replies. Dropping
        // a TCP socket with unread data can reset it before Close is seen.
        while let Some(frame) = socket.next().await {
            if frame?.is_close() {
                break;
            }
        }
        Ok::<_, tokio_tungstenite::tungstenite::Error>(())
    })
    .await??;
    Ok(())
}

#[tokio::test]
async fn saturated_inbox_preserves_packet_order() {
    let (tx, mut rx) = mpsc::channel(1);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        serve(listener.accept().await.unwrap().0, 7, &tx)
            .await
            .unwrap();
    });
    let (mut client, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/"))
        .await
        .unwrap();
    for n in 0..4 {
        client.send(Message::Binary(vec![n].into())).await.unwrap();
    }
    // Leave Connected in the only slot until the first read is pending.
    tokio::time::sleep(Duration::from_millis(20)).await;
    let Some(Event::Connected(7, _writer)) = rx.recv().await else {
        panic!()
    };
    for n in 0..4 {
        let event = timeout(Duration::from_secs(2), rx.recv()).await.unwrap();
        assert!(matches!(event, Some(Event::Packet(7, bytes)) if bytes == [n]));
    }
    client.close(None).await.unwrap();
    server.await.unwrap();
}
