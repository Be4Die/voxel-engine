use engine_relay::{Config, MAX_FRAME, Offer, Route, join, offer, serve, socket_config};
use futures_util::{SinkExt, StreamExt};
use std::io::{self, ErrorKind};
use tokio::{
    net::{TcpListener, TcpStream},
    sync::oneshot,
    time::{Duration, timeout},
};
use tokio_tungstenite::{
    MaybeTlsStream, WebSocketStream, connect_async_with_config, tungstenite::Message,
};

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;
struct Live {
    url: String,
    stop: oneshot::Sender<()>,
    task: tokio::task::JoinHandle<io::Result<()>>,
}
impl Live {
    async fn start(config: Config) -> Self {
        let socket = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("ws://{}", socket.local_addr().unwrap());
        let (stop, closed) = oneshot::channel();
        let task = tokio::spawn(serve(socket, config, async {
            let _ = closed.await;
        }));
        Self { url, stop, task }
    }
    async fn shutdown(self) {
        self.stop.send(()).unwrap();
        timeout(Duration::from_secs(2), self.task)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
    }
    async fn dial(&self) -> Socket {
        connect_async_with_config(&self.url, Some(socket_config()), true)
            .await
            .unwrap()
            .0
    }
    async fn host(&self, id: Route) -> Offer<MaybeTlsStream<TcpStream>> {
        offer(self.dial().await, id, None).await.unwrap()
    }
    async fn pair(&self, id: Route) -> (Socket, Socket) {
        let host = self.host(id).await;
        let (a, b) = tokio::join!(host.wait(), async { join(self.dial().await, id).await });
        (a.unwrap(), b.unwrap())
    }
}
async fn next(s: &mut Socket) -> Message {
    timeout(Duration::from_secs(2), s.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap()
}

#[tokio::test]
async fn binary_traffic_is_isolated_and_the_same_route_can_host_multiple_pairs() {
    let relay = Live::start(Default::default()).await;
    let (mut h1, mut g1) = relay.pair([1; 16]).await;
    let (mut h2, mut g2) = relay.pair([1; 16]).await;
    let (mut h3, mut g3) = relay.pair([2; 16]).await;
    for n in [1, 1500, MAX_FRAME] {
        let a = Message::Binary(vec![1; n].into());
        let b = Message::Binary(vec![2; n].into());
        let c = Message::Binary(vec![3; n].into());
        h1.send(a.clone()).await.unwrap();
        g2.send(b.clone()).await.unwrap();
        g3.send(c.clone()).await.unwrap();
        assert_eq!(next(&mut h3).await, c);
        assert_eq!(next(&mut h2).await, b);
        assert_eq!(next(&mut g1).await, a);
    }
    h1.close(None).await.unwrap();
    assert!(next(&mut g1).await.is_close());
    relay.shutdown().await;
    assert!(next(&mut h2).await.is_close());
    assert!(next(&mut g3).await.is_close());
}

#[tokio::test]
async fn no_cross_room_claim_duplicate_host_or_unkeyed_registration() {
    let key = "per-test-secret-key";
    let relay = Live::start(Config {
        max_peers: 8,
        host_key: Some(key.into()),
    })
    .await;
    for bad in [None, Some("mistyped-secret-key")] {
        assert_eq!(
            offer(relay.dial().await, [1; 16], bad)
                .await
                .err()
                .unwrap()
                .kind(),
            ErrorKind::PermissionDenied
        );
    }
    let h = offer(relay.dial().await, [1; 16], Some(key)).await.unwrap();
    assert_eq!(
        offer(relay.dial().await, [1; 16], Some(key))
            .await
            .err()
            .unwrap()
            .kind(),
        ErrorKind::PermissionDenied
    );
    assert_eq!(
        join(relay.dial().await, [2; 16])
            .await
            .err()
            .unwrap()
            .kind(),
        ErrorKind::NotFound
    );
    let g = join(relay.dial().await, [1; 16]).await.unwrap();
    let host = h.wait().await.unwrap();
    assert_eq!(
        join(relay.dial().await, [1; 16])
            .await
            .err()
            .unwrap()
            .kind(),
        ErrorKind::NotFound
    );
    drop((g, host));
    relay.shutdown().await;
}

#[tokio::test]
async fn malformed_frames_and_stale_offers_release_their_slots() {
    let relay = Live::start(Config {
        max_peers: 2,
        host_key: None,
    })
    .await;
    let mut bad = relay.dial().await;
    bad.send(Message::Binary(vec![1, 2, 3].into()))
        .await
        .unwrap();
    assert!(matches!(bad.next().await, None | Some(Err(_))));
    drop(relay.host([1; 16]).await);
    let fresh = timeout(Duration::from_secs(2), async {
        loop {
            let socket = relay.dial().await;
            if let Ok(o) = offer(socket, [1; 16], None).await {
                break o;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    let mut g = join(relay.dial().await, [1; 16]).await.unwrap();
    let mut h = fresh.wait().await.unwrap();
    // Guest's permit must survive moving the socket into the host task.
    assert!(
        connect_async_with_config(&relay.url, None, true)
            .await
            .is_err()
    );
    g.send(Message::Text("not binary".into())).await.unwrap();
    assert!(next(&mut h).await.is_close());
    relay.shutdown().await;
}

#[tokio::test]
async fn unfinished_handshakes_never_delay_shutdown() {
    let relay = Live::start(Default::default()).await;
    let _silent = TcpStream::connect(relay.url.trim_start_matches("ws://"))
        .await
        .unwrap();
    let _stalled = relay.dial().await;
    let pending = relay.host([42; 16]).await;
    relay.shutdown().await;
    assert!(pending.wait().await.is_err());
}

#[tokio::test]
async fn invalid_keys_and_impossible_limits_fail_startup() {
    for cfg in [
        Config {
            max_peers: 1,
            host_key: None,
        },
        Config {
            max_peers: 128,
            host_key: Some(String::new()),
        },
        Config {
            max_peers: 512,
            host_key: Some("two words with spaces".into()),
        },
    ] {
        let socket = TcpListener::bind("127.0.0.1:0").await.unwrap();
        assert_eq!(
            serve(socket, cfg, std::future::pending())
                .await
                .unwrap_err()
                .kind(),
            ErrorKind::InvalidInput
        );
    }
}
