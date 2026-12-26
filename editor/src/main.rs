#[cfg(not(target_arch = "wasm32"))]
mod server;

#[cfg(not(target_arch = "wasm32"))]
fn main() -> std::io::Result<()> {
    let mut args = std::env::args_os().skip(1);
    let usage = || std::io::Error::other("usage: engine-editor <asset-directory> [port]");
    let root = args.next().ok_or_else(usage)?;
    let port = match args.next() {
        None => 8081,
        Some(p) => p.to_str().and_then(|s| s.parse().ok()).ok_or_else(usage)?,
    };
    if args.next().is_some() {
        return Err(usage());
    }
    server::serve(std::path::Path::new(&root), port)
}
#[cfg(target_arch = "wasm32")]
fn main() {}
