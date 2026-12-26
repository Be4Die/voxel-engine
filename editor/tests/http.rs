#![cfg(not(target_arch = "wasm32"))]

use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::TcpStream,
    path::PathBuf,
    process::{Child, Command, Stdio},
    time::Duration,
};

struct Editor {
    child: Child,
    host: String,
    dir: PathBuf,
}
impl Drop for Editor {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = fs::remove_dir_all(&self.dir);
    }
}
impl Editor {
    fn start(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("engine-editor-{name}-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let child = Command::new(env!("CARGO_BIN_EXE_engine-editor"))
            .arg(&dir)
            .arg("0")
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut editor = Self {
            dir,
            child,
            host: String::new(),
        };
        let mut log = BufReader::new(editor.child.stdout.as_mut().unwrap());
        let mut line = String::new();
        log.read_line(&mut line).unwrap();
        editor.host = line
            .trim()
            .strip_prefix("http://")
            .unwrap()
            .trim_end_matches('/')
            .to_owned();
        editor
    }
    fn request(&self, method: &str, url: &str, body: &[u8], status: u16) -> Vec<u8> {
        let mut stream = TcpStream::connect(&self.host).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        write!(stream,"{method} {url} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\nContent-Length: {}\r\nX-Requested-With: EngineEditor\r\n\r\n",self.host,body.len()).unwrap();
        stream.write_all(body).unwrap();
        let mut response = vec![];
        stream.read_to_end(&mut response).unwrap();
        let split = response.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
        let headers = std::str::from_utf8(&response[..split]).unwrap();
        assert!(
            headers.starts_with(&format!("HTTP/1.1 {status} ")),
            "{headers}"
        );
        response[split + 4..].to_vec()
    }
}
#[test]
fn voxb_round_trip_atomic_rejection_and_deletion() {
    let editor = Editor::start("voxb");
    let bytes = b"VOXB\x01\x01\x02\x01\x01\0\0\0\x01\x02\xd1\x8f\x02\x00abcd";
    editor.request("POST", "/api/model/%D1%8F", bytes, 200);
    let path = "/api/model/%D1%8F.voxb";
    assert_eq!(editor.request("GET", path, b"", 200), bytes);
    assert_eq!(fs::read(editor.dir.join("я.voxb")).unwrap(), bytes);
    editor.request("POST", path, &bytes[..bytes.len() - 1], 400);
    assert_eq!(editor.request("GET", path, b"", 200), bytes);
    for name in ["..%2fother", "%5Ctmp%5Cother", "bad%00name", "a%3Ab"] {
        editor.request("POST", &format!("/api/model/{name}"), bytes, 400);
    }
    editor.request("DELETE", path, b"", 200);
    editor.request("GET", path, b"", 404);
}
#[test]
fn datasets_icons_and_local_paths() {
    let editor = Editor::start("data");
    let url = "/api/assets/items";
    assert_eq!(editor.request("GET", url, b"", 200), b"[]");
    editor.request("POST", url, br#"[{"id":1}]"#, 200);
    editor.request("POST", url, b"{}", 400);
    editor.request("POST", url, b"[", 400);
    assert_eq!(editor.request("GET", url, b"", 200), br#"[{"id":1}]"#);
    editor.request("POST", "/api/assets/unknown", b"[]", 404);
    let mut icon = vec![];
    {
        let mut encoder = png::Encoder::new(&mut icon, 1, 1);
        encoder.set_color(png::ColorType::Rgba);
        let mut writer = encoder.write_header().unwrap();
        writer.write_image_data(&[0, 128, 255, 255]).unwrap();
        writer.finish().unwrap();
    }
    let upload = "/api/assets/upload-icon?filename=a.png";
    editor.request("POST", upload, &icon, 200);
    editor.request("POST", upload, b"bad", 400);
    assert_eq!(editor.request("GET", "/assets/icons/a.png", b"", 200), icon);
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(
            editor.dir.join("data/items.json"),
            editor.dir.join("other.voxb"),
        )
        .unwrap();
        editor.request("GET", "/api/model/other.voxb", b"", 400);
        editor.request("DELETE", "/api/model/other.voxb", b"", 400);
    }
}
