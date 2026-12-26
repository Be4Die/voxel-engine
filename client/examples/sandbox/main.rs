#[cfg(not(target_arch = "wasm32"))]
mod desktop;
#[cfg(not(target_arch = "wasm32"))]
mod island;

#[cfg(not(target_arch = "wasm32"))]
fn main() -> Result<(), String> {
    desktop::run()
}
#[cfg(target_arch = "wasm32")]
fn main() {}
