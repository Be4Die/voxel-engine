# Voxel Engine

[![CI](https://github.com/Be4Die/voxel-engine/actions/workflows/ci.yml/badge.svg)](https://github.com/Be4Die/voxel-engine/actions/workflows/ci.yml) · **English** · [Русский](README.ru.md)

A modular Rust engine for editable voxel worlds. Build terrain, pick and place blocks, render the scene with **wgpu**, and persist changes in SQLite. The core library has no external dependencies.

![Beacon rendered by the engine — a lighthouse, a wooden pier and a sailboat in shallow water](docs/images/beacon.png)

## Run Beacon

Beacon is a desktop sandbox with an editable island. The example generates the terrain, trees and sailboat in Rust and embeds the [lighthouse model](client/examples/sandbox/beacon.voxb) at compile time. It runs offline after the build, without a game server or database.

Install stable Rust with Cargo (2024 edition), a C/C++ toolchain, CMake and pkg-config. On Linux, use a Vulkan or OpenGL driver and install the development packages for ALSA, xkbcommon and X11 or Wayland.

<details>
<summary>Ubuntu and Debian packages</summary>

```sh
sudo apt install build-essential cmake pkg-config libasound2-dev libxkbcommon-dev libx11-dev libwayland-dev
```
</details>

```sh
git clone https://github.com/Be4Die/voxel-engine.git
cd voxel-engine
cargo run --locked --release -p engine-client --example sandbox
```

Try extending the pier. Press **5** for wood, point at the end of the pier, then **right-click** to add a block. Press **Z** to undo. Edits last until you reset the scene or close the window.

| Action | Controls |
| --- | --- |
| Orbit / pan / zoom | Middle-drag or arrow keys / WASD / wheel |
| Remove / place | Left-click / right-click |
| Select material | 1–9 |
| Undo / reset / quit | Z / R / Esc |

## Inside the engine

| Crate | Responsibilities |
| --- | --- |
| [engine-core](core/src/lib.rs) | Chunk storage, RLE, VOXB models, structure placement, ray traversal and AABB collision |
| [engine-client](client/src/lib.rs) | Greedy meshing, instancing, shadows, water, particles, UI, interpolation and audio |
| [engine-server](server/src/lib.rs) | Indexed region reads, layered SQLite storage, WebSockets and optional TLS |
| [engine-relay](relay/src/main.rs) | Standalone binary that pairs outbound WebSockets for private games. [Build and operate](docs/relay.ru.md) |
| [engine-editor](editor/src/main.rs) | Local browser editor for voxel models, animation frames, PNG icons and JSON datasets |

The application defines materials, collision rules, simulation ticks and replication. On the server, reads check the active layer before the base world. A batch of edits becomes visible on commit.

### From a block edit to a frame

A `Chunk<16, 3>` stacks three 16³ sections into a 16 × 48 × 16 column. A change at the top of a section can also expose a face in the section above. The dirty mask tells the caller which sections to rebuild.

```rust
use engine_core::chunk::Chunk;

fn main() {
    let mut column = Chunk::<16, 3>::default();
    column.set(4, 15, 8, 5);
    assert_eq!(column.get(4, 15, 8), 5);
    assert_eq!(column.take_dirty(), 0b011);
    assert_eq!(column.dirty_mask(), 0);
}
```

Follow a click through [picking and input](client/examples/sandbox/desktop.rs), [island edits and neighboring columns](client/examples/sandbox/island.rs), [mesh generation](client/src/mesh.rs) and [GPU rendering](client/src/render.rs). Beacon tracks dirty columns separately so edits along the shoreline also update faces across column boundaries.

## Open the asset editor

From the repository root, start with a disposable copy. **Save and delete operate directly on files in the selected directory.**

```sh
work=$(mktemp -d)
cp client/examples/sandbox/beacon.voxb "$work/"
cargo run --locked --release -p engine-editor -- "$work" 8081
```

Open [127.0.0.1:8081](http://127.0.0.1:8081/) in a WebGL browser and select **3D Voxel Editor → beacon.voxb**. The editor and sandbox map material IDs to different palettes. To see edits in Beacon, copy the saved model back to `client/examples/sandbox/beacon.voxb` and rerun the sandbox command.

![Voxel Asset Studio with the lighthouse open in the 3D editor](docs/images/editor.png)

## Build and verify

```sh
cargo build --locked --release --workspace
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace --all-targets
```

**Graphics checks** require a compatible adapter even without a window. The capture command renders a frame, places a block, then checks that undo restores the original pixels. It writes a new 960 × 640 PPM and refuses to overwrite an existing file.

```sh
cargo run --locked --release -p engine-client --example sandbox -- --capture target/beacon.ppm
cargo test --locked -p engine-client --lib -- --ignored
cargo test --locked -p engine-client --test water -- --ignored
cargo test --locked -p engine-client --example sandbox -- --ignored
```

**WebAssembly** targets the client library. Browser applications can also select the simplified WebGL 1 renderer. Beacon and the editor service run natively.

```sh
rustup target add wasm32-unknown-unknown
cargo check --locked -p engine-client --target wasm32-unknown-unknown
```

## License

The engine has no project-wide license yet. The bundled Three.js and OrbitControls files are covered by their [MIT license](editor/static/vendor/LICENSE).
