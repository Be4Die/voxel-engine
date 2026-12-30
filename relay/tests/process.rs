//! Exercise the installed entry point as an independent process. The optional
//! override is used by the packaging script to test the exact packaged file.
use engine_relay::{join, offer, socket_config};
use futures_util::{SinkExt, StreamExt};
use std::{
    env,
    io::{BufRead, BufReader, Write},
    process::{Child, Command, Stdio},
    sync::mpsc,
    thread,
    time::Duration,
};
use tokio_tungstenite::{connect_async_with_config, tungstenite::Message};

const KEY: &str = "temporary-process-test";
fn relay() -> Command {
    let binary = env::var_os("ENGINE_RELAY_TEST_BINARY")
        .unwrap_or_else(|| env!("CARGO_BIN_EXE_engine-relay").into());
    let mut command = Command::new(binary);
    command.env_remove("ENGINE_RELAY_HOST_KEY");
    command
}
struct Running(Child);
impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn command_line_help_and_invalid_arguments_do_not_start_a_listener() {
    let result = relay().arg("--help").output().unwrap();
    assert!(result.status.success());
    assert!(String::from_utf8_lossy(&result.stdout).contains("--max-peers"));
    for args in [
        ["--max-peers", "1"],
        ["--bind", "invalid"],
        ["--not-an-option", "value"],
    ] {
        let result = relay().args(args).output().unwrap();
        assert!(!result.status.success());
    }
    let both = relay()
        .args(["--host-key-file", "unused"])
        .env("ENGINE_RELAY_HOST_KEY", KEY)
        .output()
        .unwrap();
    assert!(!both.status.success() && !String::from_utf8_lossy(&both.stderr).contains(KEY));
}

#[tokio::test]
async fn executable_accepts_two_outbound_websockets_and_forwards_binary_packets() {
    let key = env::temp_dir().join(format!("engine-relay-test-{}.key", std::process::id()));
    writeln!(std::fs::File::create_new(&key).unwrap(), "{KEY}").unwrap();
    let mut process = Running(
        relay()
            .args(["--bind", "127.0.0.1:0", "--max-peers", "8"])
            .arg("--host-key-file")
            .arg(&key)
            .stdout(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let stdout = process.0.stdout.take().unwrap();
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let mut line = String::new();
        BufReader::new(stdout).read_line(&mut line).unwrap();
        let _ = tx.send(line);
    });
    let welcome = rx.recv_timeout(Duration::from_secs(5)).unwrap();
    std::fs::remove_file(key).unwrap();
    assert!(!welcome.contains(KEY));
    let url = welcome.split_whitespace().nth(1).unwrap();
    assert!(url.starts_with("ws://127.0.0.1:"));
    tokio::time::timeout(Duration::from_secs(5), async {
        let dial = async || {
            connect_async_with_config(url, Some(socket_config()), true)
                .await
                .unwrap()
                .0
        };
        assert!(offer(dial().await, [1; 16], None).await.is_err());
        let waiting = offer(dial().await, [1; 16], Some(KEY)).await.unwrap();
        let mut guest = join(dial().await, [1; 16]).await.unwrap();
        let mut host = waiting.wait().await.unwrap();
        for n in [64, 1024, 65_535] {
            let frame = Message::Binary(vec![9; n].into());
            host.send(frame.clone()).await.unwrap();
            let received = guest.next().await.unwrap().unwrap();
            assert_eq!(frame, received);
            guest.send(received).await.unwrap();
            assert_eq!(host.next().await.unwrap().unwrap(), frame);
        }
        #[cfg(unix)]
        {
            assert!(
                Command::new("kill")
                    .args(["-TERM", &process.0.id().to_string()])
                    .status()
                    .unwrap()
                    .success()
            );
            assert!(host.next().await.unwrap().unwrap().is_close());
            assert!(guest.next().await.unwrap().unwrap().is_close());
            loop {
                if let Some(status) = process.0.try_wait().unwrap() {
                    assert!(status.success());
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }
    })
    .await
    .unwrap();
}
