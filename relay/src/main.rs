//! Independent relay process. TLS is terminated by the deployment proxy.
use engine_relay::{Config, serve};
use std::{
    env,
    io::{self, Read},
    net::SocketAddr,
};
use tokio::net::TcpListener;

const USAGE: &str = "engine-relay [--bind IP:PORT] [--max-peers N] [--host-key-file PATH]
  --bind       plain WebSocket listener (default 127.0.0.1:9010)
  --max-peers  all sockets including pending handshakes (default 256)
  --host-key-file  file containing a 16..128 character ASCII key (no spaces)
  Alternatively set ENGINE_RELAY_HOST_KEY to restrict who can host rooms.
  Use a WSS reverse proxy for remote access.";

fn usage() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, USAGE)
}
async fn stop() {
    #[cfg(unix)]
    if let Ok(mut term) = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
    {
        tokio::select! { _ = tokio::signal::ctrl_c() => {}, _ = term.recv() => {} }
        return;
    }
    let _ = tokio::signal::ctrl_c().await;
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> io::Result<()> {
    let mut address = SocketAddr::from(([127, 0, 0, 1], 9010));
    let mut config = Config::default();
    let mut key_file = None;
    let mut args = env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--help" | "-h" => {
                println!("{USAGE}");
                return Ok(());
            }
            "--bind" => {
                address = args
                    .next()
                    .ok_or_else(usage)?
                    .parse()
                    .map_err(|_| usage())?
            }
            "--max-peers" => {
                config.max_peers = args
                    .next()
                    .ok_or_else(usage)?
                    .parse()
                    .map_err(|_| usage())?
            }
            "--host-key-file" if key_file.is_none() => {
                key_file = Some(args.next().ok_or_else(usage)?);
            }
            _ => return Err(usage()),
        }
    }
    config.host_key = match (key_file, env::var_os("ENGINE_RELAY_HOST_KEY")) {
        (Some(_), Some(_)) => return Err(usage()),
        (None, Some(text)) => Some(text.into_string().map_err(|_| usage())?),
        (Some(path), None) => {
            let mut secret = String::new();
            std::fs::File::open(path)?
                .take(131)
                .read_to_string(&mut secret)?;
            if secret.ends_with('\n') {
                secret.pop();
                if secret.ends_with('\r') {
                    secret.pop();
                }
            }
            Some(secret)
        }
        (None, None) => None,
    };
    config.validate()?;
    if !address.ip().is_loopback() {
        eprintln!(
            "Warning: this listener uses plain WebSocket. Limit network access to your TLS proxy."
        );
    }
    let socket = TcpListener::bind(address).await?;
    println!(
        "engine-relay ws://{} · {} sockets · host key {}",
        socket.local_addr()?,
        config.max_peers,
        if config.host_key.is_some() {
            "on"
        } else {
            "off"
        }
    );
    serve(socket, config, stop()).await
}
