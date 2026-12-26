//! Loopback editor for an explicitly chosen asset directory.
use base64::{Engine as _, engine::general_purpose::STANDARD};
use engine_core::{binary::invalid, model::Model};
use percent_encoding::percent_decode_str;
use serde_json::{Value, json};
use std::{
    fs::{self, File},
    io::{self, Cursor, Error, ErrorKind, Read, Result, Write},
    net::TcpListener,
    path::{Path, PathBuf},
};
use tiny_http::{Header, Method, Request, Response, Server};

const LIMIT: u64 = 32 * 1024 * 1024;
const DATASETS: [&str; 7] = [
    "items",
    "blocks",
    "recipes",
    "stations",
    "mobs",
    "atlases",
    "world_gen",
];
type Reply = Response<Cursor<Vec<u8>>>;

fn bytes(content: &'static str, data: impl Into<Vec<u8>>) -> Reply {
    Response::from_data(data).with_header(Header::from_bytes("Content-Type", content).unwrap())
}
fn json(value: Value) -> Reply {
    bytes("application/json; charset=utf-8", value.to_string())
}
fn error(status: u16, text: &str) -> Reply {
    json(json!({"status":"error","message":text})).with_status_code(status)
}
fn decode(s: &str) -> Result<String> {
    percent_decode_str(s)
        .decode_utf8()
        .map(|s| s.into_owned())
        .map_err(|_| invalid("invalid URL encoding"))
}
fn valid(name: &str, ext: &str) -> bool {
    name.len() <= 192
        && name.strip_suffix(ext).is_some_and(|s| {
            !s.is_empty()
                && !s.starts_with('.')
                && s.chars()
                    .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '.' | ' '))
        })
}
fn path_in(root: &Path, folder: &str, file: &str, ext: &str) -> Result<PathBuf> {
    if !valid(file, ext) {
        return Err(invalid("invalid filename"));
    }
    let dir = root.join(folder);
    if !fs::symlink_metadata(&dir)?.is_dir() {
        return Err(invalid("expected a local directory"));
    }
    let path = dir.join(file);
    match fs::symlink_metadata(&path) {
        Ok(meta) if !meta.is_file() => Err(invalid("not a regular file")),
        Err(e) if e.kind() != ErrorKind::NotFound => Err(e),
        _ => Ok(path),
    }
}
fn read(path: &Path) -> Result<Vec<u8>> {
    let mut output = vec![];
    File::open(path)?.take(LIMIT + 1).read_to_end(&mut output)?;
    if output.len() as u64 > LIMIT {
        return Err(invalid("file exceeds 32 MiB"));
    }
    Ok(output)
}
fn publish(path: &Path, contents: &[u8]) -> Result<()> {
    let temp = path.with_added_extension(format!("{}.partial", std::process::id()));
    let mut f = File::create_new(&temp)?;
    let result = (|| {
        f.write_all(contents)?;
        f.sync_all()?;
        drop(f);
        fs::rename(&temp, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(temp);
    }
    result
}
fn validate_model(data: &[u8]) -> Result<()> {
    let model = Model::parse(data)?;
    let mut seen = std::collections::HashSet::new();
    if model.clips.iter().any(|clip| !seen.insert(clip.name)) {
        return Err(invalid("duplicate clip name"));
    }
    Ok(())
}
fn validate_icon(data: &[u8]) -> Result<()> {
    let mut decoder = png::Decoder::new(Cursor::new(data));
    decoder.set_limits(png::Limits {
        bytes: 16 * 1024 * 1024,
    });
    let mut png = decoder
        .read_info()
        .map_err(|_| invalid("invalid PNG header"))?;
    let n = png
        .output_buffer_size()
        .filter(|n| *n <= 16 * 1024 * 1024)
        .ok_or_else(|| invalid("icon too large"))?;
    png.next_frame(&mut vec![0; n])
        .map_err(|_| invalid("invalid PNG pixels"))?;
    Ok(())
}
fn list(root: &Path, models: bool) -> Result<Reply> {
    let (dir, ext) = if models {
        ("", ".voxb")
    } else {
        ("icons", ".png")
    };
    let path = root.join(dir);
    if !fs::symlink_metadata(&path)?.is_dir() {
        return Err(invalid("invalid directory"));
    }
    let mut files = vec![];
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if entry.file_type()?.is_file() && valid(&name, ext) {
            files.push((name, entry.metadata()?.len()));
        }
    }
    files.sort_unstable();
    Ok(json(Value::Array(
        files
            .into_iter()
            .map(|(name, size)| {
                if models {
                    json!({"name":name,"size":size})
                } else {
                    json!(name)
                }
            })
            .collect(),
    )))
}

fn route(root: &Path, method: &Method, url: &str, body: &[u8]) -> Result<Reply> {
    let (path, query) = url.split_once('?').unwrap_or((url, ""));
    let get = matches!(method, Method::Get | Method::Head);
    let post = *method == Method::Post;
    if get {
        match path {
            "/" | "/index.html" => {
                return Ok(bytes(
                    "text/html; charset=utf-8",
                    include_bytes!("../static/index.html").as_slice(),
                ));
            }
            "/vendor/three.min.js" => {
                return Ok(bytes(
                    "text/javascript",
                    include_bytes!("../static/vendor/three.min.js").as_slice(),
                ));
            }
            "/vendor/OrbitControls.js" => {
                return Ok(bytes(
                    "text/javascript",
                    include_bytes!("../static/vendor/OrbitControls.js").as_slice(),
                ));
            }
            "/api/assets/models" => return list(root, true),
            "/api/assets/icons" => return list(root, false),
            _ => {}
        }
        if let Some(s) = path.strip_prefix("/assets/icons/") {
            let path = path_in(root, "icons", &decode(s)?, ".png")?;
            return Ok(bytes("image/png", read(&path)?));
        }
    }
    let delete = path.strip_prefix("/api/assets/delete-model/");
    if let Some(name) = path
        .strip_prefix("/api/model/")
        .or(delete)
        .or_else(|| path.strip_prefix("/assets/").filter(|_| get))
    {
        let mut name = decode(name)?;
        if !name.ends_with(".voxb") {
            name.push_str(".voxb");
        }
        let target = path_in(root, "", &name, ".voxb")?;
        if *method == Method::Delete || post && delete.is_some() {
            fs::remove_file(target)?;
            return Ok(json(json!({"status":"ok","deleted":name})));
        }
        if get && delete.is_none() {
            let data = read(&target)?;
            validate_model(&data)?;
            return Ok(bytes("application/octet-stream", data));
        }
        if post {
            validate_model(body)?;
            publish(&target, body)?;
            return Ok(json(json!({"status":"ok","name":name,"bytes":body.len()})));
        }
    }
    if post && path == "/api/assets/upload-icon" {
        let (filename, pixels) = if body.starts_with(b"{") {
            let data: Value = serde_json::from_slice(body)?;
            let filename = data["filename"]
                .as_str()
                .ok_or_else(|| invalid("missing filename"))?;
            let payload = data["data"]
                .as_str()
                .ok_or_else(|| invalid("missing PNG data"))?;
            let raw = STANDARD
                .decode(
                    payload
                        .strip_prefix("data:image/png;base64,")
                        .unwrap_or(payload),
                )
                .map_err(|_| invalid("invalid base64"))?;
            (filename.to_owned(), raw)
        } else {
            (
                decode(
                    query
                        .strip_prefix("filename=")
                        .ok_or_else(|| invalid("missing filename"))?,
                )?,
                body.to_vec(),
            )
        };
        let target = path_in(root, "icons", &filename, ".png")?;
        validate_icon(&pixels)?;
        publish(&target, &pixels)?;
        return Ok(json(json!({"status":"ok","filename":filename})));
    }
    if let Some(kind) = path.strip_prefix("/api/assets/")
        && DATASETS.contains(&kind)
    {
        let target = path_in(root, "data", &format!("{kind}.json"), ".json")?;
        let world = kind == "world_gen";
        let data: Value = if get {
            match read(&target) {
                Ok(raw) => serde_json::from_slice(&raw)?,
                Err(e) if e.kind() == ErrorKind::NotFound => {
                    if world {
                        json!({})
                    } else {
                        json!([])
                    }
                }
                Err(e) => return Err(e),
            }
        } else if post {
            serde_json::from_slice(body)?
        } else {
            return Ok(error(405, "method not allowed"));
        };
        if world && !data.is_object()
            || !world
                && !data
                    .as_array()
                    .is_some_and(|a| a.iter().all(Value::is_object))
        {
            return Err(invalid("unexpected dataset shape"));
        }
        if get {
            return Ok(json(data));
        }
        let mut serialized = serde_json::to_vec_pretty(&data)?;
        serialized.push(b'\n');
        if serialized.len() as u64 > LIMIT {
            return Err(invalid("dataset too large"));
        }
        publish(&target, &serialized)?;
        return Ok(json(json!({"status":"ok"})));
    }
    Ok(error(404, "unknown endpoint"))
}
fn dispatch(root: &Path, host: &str, req: &mut Request) -> Result<Reply> {
    let header = |name: &'static str| {
        req.headers()
            .iter()
            .find(|h| h.field.equiv(name))
            .map(|h| h.value.as_str())
    };
    if header("Host") != Some(host)
        || header("Origin").is_some_and(|s| s != format!("http://{host}"))
    {
        return Ok(error(403, "invalid local origin"));
    }
    if !matches!(req.method(), Method::Get | Method::Head)
        && header("X-Requested-With") != Some("EngineEditor")
    {
        return Ok(error(403, "missing editor header"));
    }
    let mut body = Vec::new();
    if req.body_length().is_some_and(|n| n as u64 > LIMIT) {
        return Ok(error(413, "file too large"));
    }
    req.as_reader().take(LIMIT + 1).read_to_end(&mut body)?;
    if body.len() as u64 > LIMIT {
        return Ok(error(413, "file too large"));
    }
    route(root, req.method(), req.url(), &body)
}

pub fn serve(root: &Path, port: u16) -> io::Result<()> {
    fs::create_dir_all(root)?;
    let root = root.canonicalize()?;
    for subdir in ["data", "icons"] {
        let dir = root.join(subdir);
        if !dir.try_exists()? {
            fs::create_dir(&dir)?
        }
        if !fs::symlink_metadata(dir)?.is_dir() {
            return Err(invalid("expected local asset directories"));
        }
    }
    let listener = TcpListener::bind(("127.0.0.1", port))?;
    let host = listener.local_addr()?.to_string();
    let server = Server::from_listener(listener, None).map_err(Error::other)?;
    println!("http://{host}/");
    println!("Asset directory: {}", root.display());
    for mut req in server.incoming_requests() {
        let mut reply = dispatch(&root, &host, &mut req).unwrap_or_else(|e| {
            error(
                if e.kind() == ErrorKind::NotFound {
                    404
                } else {
                    400
                },
                &e.to_string(),
            )
        });
        for (k, v) in [
            ("Cache-Control", "no-store"),
            ("X-Content-Type-Options", "nosniff"),
            (
                "Content-Security-Policy",
                "default-src 'self'; script-src 'self' 'unsafe-inline'; style-src 'unsafe-inline'; img-src 'self' data:; frame-ancestors 'none'; base-uri 'none'",
            ),
        ] {
            reply.add_header(Header::from_bytes(k, v).unwrap())
        }
        let _ = req.respond(reply);
    }
    Ok(())
}
