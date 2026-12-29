use super::island::{self, COUNT, Island, MATERIALS};
use engine_client::{
    mesh::{Mesh, Mesher},
    render::{Backends, Camera, Capture, Display, Draw, GpuMesh, Renderer},
    winit::{
        application::ApplicationHandler,
        event::{MouseButton, MouseScrollDelta, TouchPhase, WindowEvent},
        event_loop::{ActiveEventLoop, EventLoop},
        keyboard::{KeyCode as Key, PhysicalKey},
        window::{Window, WindowId},
    },
};
use engine_core::ray::Hit;
use glam::{Vec2, Vec3};
use std::{
    fs::File,
    io::{BufWriter, Write},
    path::Path,
    sync::Arc,
    time::Instant,
};

struct Orbit {
    target: Vec3,
    yaw: f32,
    pitch: f32,
    distance: f32,
}
impl Default for Orbit {
    fn default() -> Self {
        Self {
            target: Vec3::new(40., 7., 40.),
            yaw: 0.66,
            pitch: 0.43,
            distance: 125.,
        }
    }
}
impl Orbit {
    fn camera(&self, time: f32) -> Camera {
        let (s, c) = self.yaw.sin_cos();
        let (a, b) = self.pitch.sin_cos();
        let offset = Vec3::new(s * b, a, c * b);
        Camera {
            eye: self.target + self.distance * offset,
            forward: -offset,
            grass_contact: None,
            fov: 43f32.to_radians(),
            far: 360.,
            time,
            sky: [0.29, 0.57, 0.71],
            sun: Vec3::new(-0.55, 0.84, 0.4),
            roll: 0.,
        }
    }
    fn rotate(&mut self, delta: Vec2) {
        self.yaw -= delta.x * 0.007;
        self.pitch = (self.pitch + delta.y * 0.007).clamp(0.06, 1.53);
    }
    fn pan(&mut self, delta: Vec2) {
        let (s, c) = self.yaw.sin_cos();
        self.target = (self.target
            + Vec3::new(c * delta.x + s * delta.y, 0., -s * delta.x + c * delta.y))
        .clamp(Vec3::ZERO, Vec3::splat(80.));
    }
    fn zoom(&mut self, delta: f32) {
        self.distance = (self.distance * (-delta * 0.12).exp()).clamp(5., 175.);
    }
}
fn pick(world: &Island, cam: &Camera, cursor: Vec2, size: Vec2) -> Option<Hit<u8>> {
    if size.min_element() <= 0. {
        return None;
    }
    let ndc = (cursor / size * 2. - Vec2::ONE) * Vec2::new(1., -1.);
    let point = cam
        .matrix(size.x / size.y)
        .inverse()
        .project_point3(ndc.extend(0.9));
    world.cast(cam.eye, (point - cam.eye).normalize())
}

struct Scene {
    island: Island,
    worker: Mesher,
    scratch: Mesh,
    parts: [[Option<GpuMesh>; 2]; COUNT],
    marker: GpuMesh,
}
impl Scene {
    fn new(renderer: &Renderer, island: Island) -> Self {
        let mut worker = Mesher::default();
        let mut scratch = Mesh::default();
        worker.voxels([1; 3], &[14], [0; 3], &mut scratch);
        let marker = renderer.upload(&scratch).expect("unit cube");
        let mut scene = Self {
            worker,
            scratch,
            island,
            parts: std::array::from_fn(|_| [None, None]),
            marker,
        };
        let now = Instant::now();
        scene.update(renderer);
        let bytes: u64 = scene
            .parts
            .iter()
            .flatten()
            .flatten()
            .map(|m| m.bytes)
            .sum();
        eprintln!(
            "Initial mesh and upload submission {:.1} ms, geometry {:.1} KiB",
            now.elapsed().as_secs_f32() * 1000.,
            bytes as f32 / 1024.
        );
        scene
    }
    fn update(&mut self, renderer: &Renderer) {
        let mask = self.island.take_dirty();
        for (i, pair) in self.parts.iter_mut().enumerate() {
            if mask & (1 << i) == 0 {
                continue;
            }
            for (layer, slot) in pair.iter_mut().enumerate() {
                self.island
                    .mesh(i, &mut self.worker, &mut self.scratch, layer == 1);
                *slot = renderer.upload(&self.scratch);
            }
        }
    }
    fn draws(&self, hit: Option<Hit<u8>>) -> Vec<Draw<'_>> {
        let mut draws = Vec::with_capacity(COUNT * 2 + 1);
        for (i, pair) in self.parts.iter().enumerate() {
            let origin = Vec3::from_array(island::origin(i).map(|x| x as f32));
            for (layer, slot) in pair.iter().enumerate() {
                if let Some(mesh) = slot {
                    draws.push(Draw {
                        mesh,
                        origin,
                        basis: glam::Mat3::IDENTITY,
                        center: origin + Vec3::new(8., 24., 8.),
                        radius: 27.,
                        transparent: layer == 1,
                    })
                }
            }
        }
        if let Some(hit) = hit
            && let Some(previous) = hit.previous
        {
            let origin = Vec3::from_array(std::array::from_fn(|i| {
                hit.cell[i] as f32 + (previous[i] - hit.cell[i]) as f32 * 0.025
            }));
            draws.push(Draw {
                mesh: &self.marker,
                origin,
                basis: glam::Mat3::IDENTITY,
                center: origin + Vec3::splat(0.5),
                radius: 1.,
                transparent: false,
            });
        }
        draws
    }
}

struct Session {
    window: Arc<Window>,
    display: Display,
    scene: Scene,
    orbit: Orbit,
    cursor: Option<Vec2>,
    drag: bool,
    touch: Option<(u64, Vec2)>,
    brush: u8,
    start: Instant,
}
impl Session {
    fn open(
        el: &ActiveEventLoop,
        paths: &[Backends],
        saved: Option<(Island, Orbit, u8)>,
    ) -> Result<Self, String> {
        let window = Arc::new(
            el.create_window(
                Window::default_attributes()
                    .with_title("Beacon")
                    .with_inner_size(winit::dpi::LogicalSize::new(1200, 800)),
            )
            .map_err(|e| e.to_string())?,
        );
        let display = pollster::block_on(Display::open(window.clone(), &island::atlas(), paths))?;
        let (island, orbit, brush) = saved.unwrap_or_else(|| (Island::new(), Orbit::default(), 7));
        let scene = Scene::new(&display.renderer, island);
        let session = Self {
            window,
            display,
            scene,
            orbit,
            cursor: None,
            drag: false,
            touch: None,
            brush,
            start: Instant::now(),
        };
        session.title();
        session.window.request_redraw();
        Ok(session)
    }
    fn title(&self) {
        self.window.set_title(&format!("Beacon   |   {} · {}   |   LMB remove   RMB build   Middle orbit   1–9 palette   Z undo   R reset", self.brush,MATERIALS[self.brush as usize-1]));
    }
    fn hit(&self) -> Option<Hit<u8>> {
        let size = self.window.inner_size();
        pick(
            &self.scene.island,
            &self.orbit.camera(0.),
            self.cursor?,
            Vec2::new(size.width as f32, size.height as f32),
        )
    }
    fn edit(&mut self, add: bool) {
        if let Some(hit) = self.hit() {
            self.scene
                .island
                .edit(hit, if add { self.brush } else { 0 });
        }
    }
    fn handle(&mut self, el: &ActiveEventLoop, event: WindowEvent) -> Result<(), String> {
        match event {
            WindowEvent::CloseRequested => el.exit(),
            WindowEvent::Resized(size) => self.display.resize(size.width, size.height),
            WindowEvent::Focused(false) | WindowEvent::CursorLeft { .. } => {
                self.cursor = None;
                self.drag = false;
                self.touch = None;
            }
            WindowEvent::KeyboardInput { event, .. } if event.state.is_pressed() => {
                if let PhysicalKey::Code(k) = event.physical_key {
                    match k {
                        Key::Escape => el.exit(),
                        Key::KeyR if !event.repeat => {
                            self.scene.island = Island::new();
                            self.orbit = Orbit::default();
                        }
                        Key::KeyZ => self.scene.island.undo(),
                        Key::KeyW => self.orbit.pan(Vec2::NEG_Y * 2.),
                        Key::KeyS => self.orbit.pan(Vec2::Y * 2.),
                        Key::KeyA => self.orbit.pan(Vec2::NEG_X * 2.),
                        Key::KeyD => self.orbit.pan(Vec2::X * 2.),
                        Key::ArrowUp => self.orbit.rotate(Vec2::Y * 8.),
                        Key::ArrowDown => self.orbit.rotate(Vec2::NEG_Y * 8.),
                        Key::ArrowLeft => self.orbit.rotate(Vec2::X * 8.),
                        Key::ArrowRight => self.orbit.rotate(Vec2::NEG_X * 8.),
                        _ => {
                            if let Some(index) = [
                                Key::Digit1,
                                Key::Digit2,
                                Key::Digit3,
                                Key::Digit4,
                                Key::Digit5,
                                Key::Digit6,
                                Key::Digit7,
                                Key::Digit8,
                                Key::Digit9,
                            ]
                            .iter()
                            .position(|&n| n == k)
                            {
                                self.brush = index as u8 + 1;
                                self.title();
                            }
                        }
                    }
                }
            }
            WindowEvent::MouseInput { state, button, .. } => match button {
                MouseButton::Middle => self.drag = state.is_pressed(),
                MouseButton::Left | MouseButton::Right if state.is_pressed() => {
                    self.edit(button == MouseButton::Right)
                }
                _ => {}
            },
            WindowEvent::CursorMoved { position, .. } => {
                let at = Vec2::new(position.x as f32, position.y as f32);
                if let Some(previous) = self.cursor.replace(at)
                    && self.drag
                {
                    self.orbit.rotate(at - previous);
                }
            }
            WindowEvent::MouseWheel { delta, .. } => self.orbit.zoom(match delta {
                MouseScrollDelta::LineDelta(_, y) => y,
                MouseScrollDelta::PixelDelta(p) => p.y as f32 / 50.,
            }),
            WindowEvent::Touch(t) => {
                let point = Vec2::new(t.location.x as f32, t.location.y as f32);
                match t.phase {
                    TouchPhase::Started if self.touch.is_none() => {
                        self.touch = Some((t.id, point));
                        self.cursor = Some(point);
                    }
                    TouchPhase::Moved if self.touch.is_some_and(|(id, _)| id == t.id) => {
                        if let Some(old) = self.cursor.replace(point) {
                            self.orbit.rotate(point - old);
                        }
                    }
                    TouchPhase::Ended | TouchPhase::Cancelled
                        if self.touch.is_some_and(|(id, _)| id == t.id) =>
                    {
                        if let Some((_, start)) = self.touch.take()
                            && t.phase == TouchPhase::Ended
                            && start.distance(point) < 5.
                        {
                            self.edit(true);
                        }
                    }
                    _ => {}
                }
            }
            WindowEvent::RedrawRequested => {
                let size = self.window.inner_size();
                if size.width == 0 || size.height == 0 {
                    return Ok(());
                }
                self.scene.update(&self.display.renderer);
                let cam = self.orbit.camera(self.start.elapsed().as_secs_f32());
                let draws = self.scene.draws(self.hit());
                self.display.present(&cam, &draws)?;
            }
            _ => return Ok(()),
        }
        self.window.request_redraw();
        Ok(())
    }
}
struct App {
    paths: Vec<Backends>,
    active: Option<Session>,
    saved: Option<(Island, Orbit, u8)>,
    error: Option<String>,
}
impl ApplicationHandler for App {
    fn resumed(&mut self, el: &ActiveEventLoop) {
        if self.active.is_some() {
            return;
        }
        match Session::open(el, &self.paths, self.saved.take()) {
            Ok(s) => self.active = Some(s),
            Err(e) => {
                self.error = Some(e);
                el.exit();
            }
        }
    }
    fn suspended(&mut self, _: &ActiveEventLoop) {
        if let Some(session) = self.active.take() {
            let mut island = session.scene.island;
            island.invalidate();
            self.saved = Some((island, session.orbit, session.brush));
        }
    }
    fn window_event(&mut self, el: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        if let Some(session) = &mut self.active
            && id == session.window.id()
            && let Err(e) = session.handle(el, event)
        {
            self.error = Some(e);
            el.exit();
        }
    }
}

const WIDTH: u32 = 960;
const HEIGHT: u32 = 640;
fn headless(paths: &[Backends], output: Option<&Path>) -> Result<(), String> {
    let mut device = None;
    let mut failures = Vec::new();
    let atlas = island::atlas();
    for &path in paths {
        match pollster::block_on(Capture::new(path, WIDTH, HEIGHT, &atlas)) {
            Ok(gpu) => {
                device = Some(gpu);
                break;
            }
            Err(e) => failures.push(e),
        }
    }
    let mut gpu = device.ok_or_else(|| failures.join(", "))?;
    let mut scene = Scene::new(&gpu.renderer, Island::new());
    let cam = Orbit::default().camera(0.);
    let baseline = gpu.rgba(&cam, &scene.draws(None))?;
    if let Some(path) = output {
        let save = || -> std::io::Result<()> {
            let mut file = BufWriter::new(File::create_new(path)?);
            writeln!(file, "P6\n{WIDTH} {HEIGHT}\n255")?;
            for pixel in baseline.as_chunks::<4>().0 {
                file.write_all(&pixel[..3])?;
            }
            file.flush()
        };
        save().map_err(|e| e.to_string())?;
    }
    let size = Vec2::new(WIDTH as f32, HEIGHT as f32);
    let hit = pick(&scene.island, &cam, size * 0.5, size).ok_or("center ray missed")?;
    if !scene.island.edit(hit, 7) {
        return Err("could not place voxel".into());
    }
    scene.update(&gpu.renderer);
    let edited = gpu.rgba(&cam, &scene.draws(None))?;
    let changed = baseline
        .as_chunks::<4>()
        .0
        .iter()
        .zip(edited.as_chunks::<4>().0)
        .filter(|(a, b)| a != b)
        .count();
    if changed < 4 {
        return Err("edit was invisible".into());
    }
    scene.island.undo();
    scene.update(&gpu.renderer);
    if gpu.rgba(&cam, &scene.draws(None))? != baseline {
        return Err("undo failed to restore frame".into());
    }
    println!("Headless scene OK, {changed} pixels changed and restored");
    Ok(())
}

pub fn run() -> Result<(), String> {
    let mut capture = None;
    let mut check = false;
    let mut api = String::from("auto");
    let mut args = std::env::args().skip(1);
    const HELP: &str =
        "sandbox [--backend auto|vulkan|gl|metal|dx12] [--headless | --capture FILE.ppm]";
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--backend" => api = args.next().ok_or(HELP)?,
            "--headless" => check = true,
            "--capture" => capture = Some(args.next().ok_or(HELP)?),
            "--help" => {
                println!("{HELP}");
                return Ok(());
            }
            _ => return Err(HELP.into()),
        }
    }
    let paths = match api.as_str() {
        "gl" => vec![Backends::GL],
        "vulkan" => vec![Backends::VULKAN],
        "metal" => vec![Backends::METAL],
        "dx12" => vec![Backends::DX12],
        "auto" if cfg!(target_os = "macos") => vec![Backends::METAL],
        "auto" if cfg!(target_os = "windows") => {
            vec![Backends::DX12, Backends::VULKAN, Backends::GL]
        }
        "auto" => vec![Backends::VULKAN, Backends::GL],
        _ => return Err(HELP.into()),
    };
    if check || capture.is_some() {
        return headless(&paths, capture.as_deref().map(Path::new));
    }
    let mut app = App {
        paths,
        active: None,
        saved: None,
        error: None,
    };
    EventLoop::new()
        .map_err(|e| e.to_string())?
        .run_app(&mut app)
        .map_err(|e| e.to_string())?;
    app.error.map_or(Ok(()), Err)
}

#[test]
#[ignore = "requires an offscreen GPU adapter"]
fn capture_edit_and_undo() {
    headless(&[Backends::all()], None).unwrap();
}
