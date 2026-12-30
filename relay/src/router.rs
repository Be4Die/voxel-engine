use super::*;
use std::{
    collections::{HashMap, hash_map::Entry},
    sync::{Arc, Mutex},
};
use subtle::ConstantTimeEq;
use tokio::{
    net::{TcpListener, TcpStream},
    sync::{OwnedSemaphorePermit, Semaphore, oneshot, watch},
    task::JoinSet,
    time::{Instant, interval_at},
};
use tokio_tungstenite::accept_async_with_config;

type Socket = WebSocketStream<TcpStream>;

/// Both halves of a pair and all unfinished handshakes consume one slot each.
pub struct Config {
    pub max_peers: usize,
    /// Optional host-only access policy. Never transported in URLs.
    pub host_key: Option<String>,
}
impl Default for Config {
    fn default() -> Self {
        Self {
            max_peers: 256,
            host_key: None,
        }
    }
}
impl Config {
    pub fn validate(&self) -> io::Result<()> {
        if !(2..=65_536).contains(&self.max_peers)
            || self
                .host_key
                .as_deref()
                .is_some_and(|s| !host_key_valid(s.as_bytes()))
        {
            return Err(Error::new(
                ErrorKind::InvalidInput,
                "invalid relay limits or access key",
            ));
        }
        Ok(())
    }
}

struct Endpoint {
    socket: Socket,
    _slot: OwnedSemaphorePermit,
}
struct Router {
    offers: Mutex<HashMap<Route, Option<oneshot::Sender<Endpoint>>>>,
    access: Option<String>,
}

struct Lease<'a> {
    router: &'a Router,
    id: Route,
}
impl Drop for Lease<'_> {
    fn drop(&mut self) {
        self.router.offers.lock().unwrap().remove(&self.id);
    }
}
impl Router {
    fn reserve(&self, id: Route) -> Option<(Lease<'_>, oneshot::Receiver<Endpoint>)> {
        let mut routes = self.offers.lock().unwrap();
        let Entry::Vacant(slot) = routes.entry(id) else {
            return None;
        };
        let (tx, rx) = oneshot::channel();
        slot.insert(Some(tx));
        Some((Lease { router: self, id }, rx))
    }
    fn claim(&self, id: &Route) -> Option<oneshot::Sender<Endpoint>> {
        self.offers.lock().unwrap().get_mut(id)?.take()
    }
    fn allowed(&self, key: &[u8]) -> bool {
        match &self.access {
            Some(expected) => bool::from(expected.as_bytes().ct_eq(key)),
            None => key.is_empty(),
        }
    }
}

/// Run until shutdown. The daemon accepts existing WebSockets only and
/// never connects to an address chosen by a peer. Rooms live in memory.
pub async fn serve(
    listener: TcpListener,
    config: Config,
    shutdown: impl Future<Output = ()>,
) -> io::Result<()> {
    config.validate()?;
    let router = Arc::new(Router {
        offers: Mutex::default(),
        access: config.host_key,
    });
    let slots = Arc::new(Semaphore::new(config.max_peers));
    // Bound upgrade churn separately from live sockets. The origin may
    // be a reverse proxy shared by every player, so never key by proxy IP.
    let rate = config.max_peers.max(64);
    let mut budget = rate;
    let mut window = Instant::now();
    let mut tasks = JoinSet::new();
    let (closing, _) = watch::channel(());
    tokio::pin!(shutdown);
    let result = loop {
        tokio::select! {
            biased;
            _ = &mut shutdown => break Ok(()),
            Some(done) = tasks.join_next(), if !tasks.is_empty() => {
                if let Err(e) = done {
                    break Err(Error::other(e));
                }
            },
            next = listener.accept() => {
                let (stream, _) = match next {
                    Ok(next) => next,
                    Err(e) => break Err(e),
                };
                let Ok(slot) = slots.clone().try_acquire_owned() else { continue };
                if window.elapsed() >= Duration::from_secs(1) {
                    window = Instant::now();
                    budget = rate;
                }
                if budget==0 { continue; }
                budget-=1;
                let router = router.clone();
                let mut stop = closing.subscribe();
                tasks.spawn(async move {
                    // Errors here concern only this connection. Never log the
                    // first frame, which can contain an operator credential.
                    let _ = handle(stream, slot, &router, &mut stop).await;
                });
            }
        }
    };
    drop(listener);
    drop(closing);
    let drain = async { while tasks.join_next().await.is_some() {} };
    if timeout(Duration::from_millis(500), drain).await.is_err() {
        tasks.shutdown().await;
    }
    result
}

async fn hello(socket: &mut Socket) -> io::Result<(u8, Route, Vec<u8>)> {
    let Some(Ok(Message::Binary(data))) = socket.next().await else {
        return Err(invalid());
    };
    if !(20..=148).contains(&data.len()) || data[..3] != VERSION {
        return Err(invalid());
    }
    let id = data[4..20].try_into().unwrap();
    Ok((data[3], id, data[20..].to_vec()))
}

async fn status(socket: &mut Socket, byte: u8) -> io::Result<()> {
    send(socket, Message::Binary(vec![byte].into())).await
}
async fn close(socket: &mut Socket) {
    let _ = timeout(Duration::from_millis(200), socket.close(None)).await;
}

async fn handle(
    stream: TcpStream,
    slot: OwnedSemaphorePermit,
    router: &Router,
    stop: &mut watch::Receiver<()>,
) -> io::Result<()> {
    stream.set_nodelay(true)?;
    let (socket, (kind, id, key)) = tokio::select! {
        _ = stop.changed() => return Ok(()),
        result = timeout(TIMEOUT, async {
            let mut socket = accept_async_with_config(stream, Some(socket_config())).await.map_err(Error::other)?;
            let info = hello(&mut socket).await?;
            Ok::<_, io::Error>((socket, info))
        }) => result??,
    };
    let mut peer = Endpoint {
        socket,
        _slot: slot,
    };
    if kind == JOIN && key.is_empty() {
        // Move the entire endpoint, including its admission permit, to the
        // host task. There is no unbounded message queue between the two.
        if let Some(tx) = router.claim(&id) {
            if let Err(returned) = tx.send(peer) {
                peer = returned
            } else {
                return Ok(());
            }
        }
        status(&mut peer.socket, MISSING).await?;
    } else if kind == OFFER
        && router.allowed(&key)
        && let Some((lease, receiver)) = router.reserve(id)
    {
        status(&mut peer.socket, WAITING).await?;
        let guest = tokio::select! {
            _ = stop.changed() => None,
            result = wait(&mut peer.socket, receiver) => result?,
        };
        // Release immediately. A replacement offer may use the same route
        // while this pair continues playing.
        drop(lease);
        if let Some(mut guest) = guest {
            status(&mut peer.socket, PAIRED).await?;
            status(&mut guest.socket, PAIRED).await?;
            tokio::select! {
                _ = stop.changed() => {},
                _ = forward(&mut peer.socket, &mut guest.socket) => {},
            }
            tokio::join!(close(&mut peer.socket), close(&mut guest.socket));
            return Ok(());
        }
    } else {
        status(&mut peer.socket, REJECTED).await?;
    }
    close(&mut peer.socket).await;
    Ok(())
}

const PULSE: Duration = Duration::from_secs(20);
async fn pulse(socket: &mut Socket, last: Instant) -> io::Result<()> {
    if last.elapsed() > DEAD {
        return Err(ErrorKind::TimedOut.into());
    }
    send(socket, Message::Ping(Default::default())).await
}

async fn wait(
    socket: &mut Socket,
    mut guest: oneshot::Receiver<Endpoint>,
) -> io::Result<Option<Endpoint>> {
    let mut ping = interval_at(Instant::now() + PULSE, PULSE);
    let mut last = Instant::now();
    loop {
        tokio::select! {
            offered = &mut guest => return Ok(offered.ok()),
            _ = ping.tick() => pulse(socket,last).await?,
            frame = socket.next() => {
                if !relay(frame.transpose().map_err(Error::other)?, socket, None).await? {
                    return Ok(None);
                }
                last = Instant::now();
            }
        }
    }
}

async fn relay(
    frame: Option<Message>,
    src: &mut Socket,
    dst: Option<&mut Socket>,
) -> io::Result<bool> {
    match frame {
        Some(msg @ Message::Binary(_)) => send(dst.ok_or_else(invalid)?, msg).await?,
        Some(Message::Ping(_)) => timeout(TIMEOUT, src.flush()).await?.map_err(Error::other)?,
        Some(Message::Pong(_)) => {}
        Some(Message::Close(_)) => {
            let _ = timeout(Duration::from_millis(100), src.flush()).await;
            return Ok(false);
        }
        _ => return Ok(false),
    }
    Ok(true)
}

async fn forward(a: &mut Socket, b: &mut Socket) -> io::Result<()> {
    let mut ping = interval_at(Instant::now() + PULSE, PULSE);
    let (mut last_a, mut last_b) = (Instant::now(), Instant::now());
    loop {
        tokio::select! {
            _ = ping.tick() => {
                pulse(a,last_a).await?;
                pulse(b,last_b).await?;
            }
            frame = a.next() => {
                if !relay(frame.transpose().map_err(Error::other)?, a, Some(b)).await? {
                    return Ok(());
                }
                last_a = Instant::now();
            }
            frame = b.next() => {
                if !relay(frame.transpose().map_err(Error::other)?, b, Some(a)).await? {
                    return Ok(());
                }
                last_b = Instant::now();
            }
        }
    }
}
