use crate::{
    mesh::Mesh,
    sky::{Assets, Dome, MAX_LIGHTS, SkyFrame},
};
use glam::{Mat4, Vec3, Vec4};
use std::sync::Arc;
use std::sync::{Mutex, OnceLock};
pub use wgpu::Backends;
use wgpu::util::DeviceExt;
use wgpu::*;
use winit::window::Window;
#[cfg(not(target_arch = "wasm32"))]
mod profile;
#[cfg(not(target_arch = "wasm32"))]
pub use profile::FrameProfile;
pub(crate) mod shadow;
use shadow::ShadowMap;
pub use shadow::ShadowQuality;

#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
#[repr(C)]
struct Uniform {
    vp: [f32; 16],
    eye_time: [f32; 4],
    sun_fog: [f32; 4],
    sky: [f32; 4],
    display_sky: [f32; 4],
    sky_vp: [f32; 16],
    light_vp: [f32; 16],
    shadow: [f32; 4],
    ambient: [f32; 4],
    direct: [f32; 4],
    fog: [f32; 4],
    star: [f32; 4],
    lights: [[f32; 4]; MAX_LIGHTS],
    colors: [[f32; 4]; MAX_LIGHTS],
    grass_contact: [f32; 4],
}
pub struct Camera {
    pub eye: Vec3,
    /// Foot position of the actor bending grass, in world coordinates.
    pub grass_contact: Option<Vec3>,
    pub forward: Vec3,
    pub fov: f32,
    pub far: f32,
    pub time: f32,
    pub sky: [f32; 3],
    pub sun: Vec3,
    pub roll: f32,
}
impl Camera {
    pub(crate) fn grass_uniform(&self) -> [f32; 4] {
        self.grass_contact
            .map_or([0.; 4], |p| p.extend(1.).to_array())
    }
    pub fn up(&self) -> Vec3 {
        if self.roll == 0. {
            return Vec3::Y;
        }
        let right = self.forward.cross(Vec3::Y).normalize_or(Vec3::X);
        let base = right.cross(self.forward).normalize_or(Vec3::Y);
        (base * self.roll.cos() + right * self.roll.sin()).normalize_or(Vec3::Y)
    }
    pub fn matrix(&self, aspect: f32) -> Mat4 {
        glam::camera::rh::proj::directx::perspective(self.fov, aspect, 0.18, self.far)
            * glam::camera::rh::view::look_to_mat4(self.eye, self.forward, self.up())
    }
}
pub(crate) enum MeshBuffers {
    Wgpu {
        vertices: Buffer,
        indices: Buffer,
        format: IndexFormat,
        count: u32,
    },
    #[cfg(target_arch = "wasm32")]
    Gl(crate::webgl1::Buffers),
}
pub struct GpuMesh {
    pub(crate) lines: bool,
    pub(crate) shared: bool,
    pub(crate) buffers: MeshBuffers,
    /// Private GPU allocation. The shared quad index buffer is counted once per device.
    pub bytes: u64,
}
#[derive(Clone, Copy)]
pub struct Draw<'a> {
    pub mesh: &'a GpuMesh,
    pub origin: Vec3,
    /// Object rotation and uniform scale. Translation is supplied by origin.
    pub basis: glam::Mat3,
    pub center: Vec3,
    pub radius: f32,
    pub transparent: bool,
}
// Preserve mesh coordinates at native resolution. Pack the translation into
// the last lane of each basis column for both shadow and color draws.
type Transform = [[f32; 4]; 3];
const INSTANCE_STRIDE: u64 = size_of::<Transform>() as u64;
impl Draw<'_> {
    fn transform(&self) -> Transform {
        [
            self.basis.x_axis.extend(self.origin.x).to_array(),
            self.basis.y_axis.extend(self.origin.y).to_array(),
            self.basis.z_axis.extend(self.origin.z).to_array(),
        ]
    }
}
pub(crate) fn frustum(vp: Mat4) -> [Vec4; 6] {
    let [x, y, z, w] = vp.transpose().to_cols_array_2d().map(Vec4::from_array);
    [w + x, w - x, w + y, w - y, z, w - z].map(|p| p / p.truncate().length())
}

pub(crate) fn visible_draws(
    vp: Mat4,
    camera: &Camera,
    draws: &[Draw],
    visible: &mut Vec<(usize, f32)>,
    mut visit: impl FnMut(usize, &Draw),
) {
    let planes = frustum(vp);
    visible.clear();
    for (i, d) in draws.iter().enumerate() {
        visit(i, d);
        let distance = d.center.distance_squared(camera.eye);
        if distance <= (camera.far + d.radius).powi(2)
            && planes
                .iter()
                .all(|p| p.dot(d.center.extend(1.)) >= -d.radius)
        {
            visible.push((i, distance));
        }
    }
    visible.sort_unstable_by(|&(a, da), &(b, db)| {
        draws[a]
            .transparent
            .cmp(&draws[b].transparent)
            .then_with(|| {
                if draws[a].transparent {
                    db.total_cmp(&da)
                } else {
                    draws[a]
                        .mesh
                        .batch_key()
                        .cmp(&draws[b].mesh.batch_key())
                        .then_with(|| da.total_cmp(&db))
                }
            })
    });
}

pub struct Renderer(Backend);
#[cfg_attr(
    target_arch = "wasm32",
    expect(
        clippy::large_enum_variant,
        reason = "A single persistent renderer per window keeps both backends inline"
    )
)]
enum Backend {
    Wgpu(WgpuRenderer),
    #[cfg(target_arch = "wasm32")]
    Gl(crate::webgl1::WebGl1),
}

impl Renderer {
    /// WebGL 1 retains vertex ambient occlusion without a shadow-map pass.
    pub fn supports_shadows(&self) -> bool {
        matches!(&self.0, Backend::Wgpu(_))
    }

    /// Safe to call every frame. Reallocate depth storage only on a change.
    pub fn set_shadow_quality(&mut self, quality: ShadowQuality) {
        match &mut self.0 {
            Backend::Wgpu(r) if r.shadow.quality != quality => {
                r.shadow = ShadowMap::new(&r.device, quality, r.shadow.layout.clone());
            }
            _ => {}
        }
    }

    /// Display the same indexed geometry as line pairs on all backends.
    pub fn set_wireframe(&mut self, enabled: bool) {
        match &mut self.0 {
            Backend::Wgpu(r) => r.wireframe = enabled,
            #[cfg(target_arch = "wasm32")]
            Backend::Gl(r) => r.wireframe = enabled,
        }
    }
    /// Indexed line pairs, with unlit RGB in the packed UV and material bytes.
    pub fn upload_lines(&self, mesh: &Mesh) -> Option<GpuMesh> {
        if !mesh.indices.len().is_multiple_of(2) {
            return None;
        }
        let mut gpu = self.upload(mesh)?;
        gpu.lines = true;
        Some(gpu)
    }

    pub fn ui(&self, font: &'static [u8]) -> std::io::Result<crate::ui::Ui> {
        match &self.0 {
            Backend::Wgpu(r) => crate::ui::Ui::new(r.device(), r.format(), font),
            #[cfg(target_arch = "wasm32")]
            Backend::Gl(_) => crate::ui::Ui::legacy(font),
        }
    }
    pub fn upload(&self, mesh: &Mesh) -> Option<GpuMesh> {
        match &self.0 {
            Backend::Wgpu(r) => r.upload(mesh),
            #[cfg(target_arch = "wasm32")]
            Backend::Gl(r) => r.upload(mesh),
        }
    }
    pub fn prewarm_sky(&mut self, camera: &Camera) {
        match &mut self.0 {
            Backend::Wgpu(r) => r.prewarm_sky(camera),
            #[cfg(target_arch = "wasm32")]
            Backend::Gl(_) => {}
        }
    }
    pub fn set_sky(&self, frame: SkyFrame, assets: impl FnOnce() -> Assets) {
        match &self.0 {
            Backend::Wgpu(r) => r.set_sky(frame, assets),
            #[cfg(target_arch = "wasm32")]
            Backend::Gl(r) => r.set_sky(frame, assets),
        }
    }
    pub fn device(&self) -> &Device {
        match &self.0 {
            Backend::Wgpu(r) => r.device(),
            #[cfg(target_arch = "wasm32")]
            Backend::Gl(_) => panic!("WebGL 1 has no wgpu device"),
        }
    }
    pub fn format(&self) -> TextureFormat {
        match &self.0 {
            Backend::Wgpu(r) => r.format(),
            #[cfg(target_arch = "wasm32")]
            Backend::Gl(_) => TextureFormat::Rgba8Unorm,
        }
    }
}

pub(crate) struct WgpuRenderer {
    sky: OnceLock<Mutex<Dome>>,
    quad_indices: OnceLock<Buffer>,
    frame_layout: BindGroupLayout,
    shader: ShaderModule,
    shadow: ShadowMap,
    shadow_pass: RenderPipeline,
    casters: Vec<usize>,
    format: TextureFormat,
    device: Device,
    queue: Queue,
    solid: RenderPipeline,
    wire: RenderPipeline,
    lines: RenderPipeline,
    wireframe: bool,
    water: RenderPipeline,
    bindings: BindGroup,
    uniform: Buffer,
    instances: Buffer,
    transforms: Vec<Transform>,
    depth: TextureView,
    width: u32,
    height: u32,
    visible: Vec<(usize, f32)>,
}
pub(crate) const DEPTH: TextureFormat = TextureFormat::Depth24Plus;
fn depth(device: &Device, width: u32, height: u32) -> TextureView {
    device
        .create_texture(&TextureDescriptor {
            label: Some("scene depth"),
            size: Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: DEPTH,
            usage: TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        })
        .create_view(&Default::default())
}
fn transforms(device: &Device, count: usize) -> Buffer {
    device.create_buffer(&BufferDescriptor {
        label: Some("mesh transforms"),
        size: count as u64 * INSTANCE_STRIDE,
        usage: BufferUsages::VERTEX | BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}
// Mesh::quad emits two possible diagonals depending on AO. A distant
// surface normally uses just the first one. Verify the pattern exactly
// before sharing one 192 KiB u16 buffer across the entire renderer.
fn quad_pattern(vertices: usize, indices: &[u32]) -> bool {
    (16..=65536).contains(&vertices)
        && vertices.is_multiple_of(4)
        && indices.len() == vertices / 4 * 6
        && indices
            .as_chunks::<6>()
            .0
            .iter()
            .enumerate()
            .all(|(i, quad)| {
                let v = 4 * i as u32;
                *quad == [v, v + 1, v + 2, v, v + 2, v + 3]
            })
}

fn short_indices(vertex_count: usize, original: &[u32], dst: &mut Vec<u16>) -> bool {
    if vertex_count > 65536 {
        return false;
    }
    dst.clear();
    dst.reserve(original.len().next_multiple_of(2));
    for &i in original {
        let Ok(value) = u16::try_from(i) else {
            return false;
        };
        dst.push(value);
    }
    // Queue::write_buffer requires 4-byte alignment. Padding isn't drawn.
    if dst.len() % 2 == 1 {
        dst.push(0);
    }
    true
}
impl GpuMesh {
    // Unique geometry keeps front-to-back order. Shared opaque models form
    // contiguous instance runs. Identity is compared only within this frame.
    fn batch_key(&self) -> usize {
        if self.shared {
            std::ptr::from_ref(self) as usize
        } else {
            0
        }
    }
    /// Opt in models reused at many positions. Transparent order is preserved.
    pub fn shared(mut self) -> Self {
        self.shared = true;
        self
    }

    pub(crate) fn new(device: &Device, queue: &Queue, mesh: &Mesh) -> Option<GpuMesh> {
        Self::upload(device, queue, mesh, None)
    }

    fn upload(
        device: &Device,
        _queue: &Queue,
        mesh: &Mesh,
        shared: Option<&OnceLock<Buffer>>,
    ) -> Option<GpuMesh> {
        if mesh.indices.is_empty() {
            return None;
        }
        let create = |bytes: &[u8], usage| {
            // Browser GPU processes can exhaust shared mapping slots during terrain streaming.
            #[cfg(target_arch = "wasm32")]
            {
                let buffer = device.create_buffer(&BufferDescriptor {
                    label: None,
                    size: bytes.len() as u64,
                    usage: usage | BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                });
                _queue.write_buffer(&buffer, 0, bytes);
                buffer
            }
            #[cfg(not(target_arch = "wasm32"))]
            device.create_buffer_init(&util::BufferInitDescriptor {
                label: None,
                contents: bytes,
                usage,
            })
        };
        let vertices = create(bytemuck::cast_slice(&mesh.vertices), BufferUsages::VERTEX);
        thread_local! { static SHORT: std::cell::RefCell<Vec<u16>> = const { std::cell::RefCell::new(Vec::new()) }; }
        let shared = shared.filter(|_| quad_pattern(mesh.vertices.len(), &mesh.indices));
        let (indices, format) = if let Some(cache) = shared {
            let buffer = cache.get_or_init(|| {
                let pattern: Vec<_> = (0..=u16::MAX)
                    .step_by(4)
                    .flat_map(|v| [v, v + 1, v + 2, v, v + 2, v + 3])
                    .collect();
                create(bytemuck::cast_slice(&pattern), BufferUsages::INDEX)
            });
            (buffer.clone(), IndexFormat::Uint16)
        } else {
            SHORT.with_borrow_mut(|short| {
                if short_indices(mesh.vertices.len(), &mesh.indices, short) {
                    (
                        create(bytemuck::cast_slice(short), BufferUsages::INDEX),
                        IndexFormat::Uint16,
                    )
                } else {
                    (
                        create(bytemuck::cast_slice(&mesh.indices), BufferUsages::INDEX),
                        IndexFormat::Uint32,
                    )
                }
            })
        };
        Some(GpuMesh {
            lines: false,
            shared: false,
            bytes: vertices.size() + if shared.is_some() { 0 } else { indices.size() },
            buffers: MeshBuffers::Wgpu {
                vertices,
                indices,
                format,
                count: mesh.indices.len() as u32,
            },
        })
    }

    pub(crate) fn draw(&self, pass: &mut RenderPass<'_>) {
        self.draw_instances(pass, 1);
    }
    fn draw_instances(&self, pass: &mut RenderPass<'_>, n: u32) {
        let (vertices, indices, format, count) = match &self.buffers {
            MeshBuffers::Wgpu {
                vertices,
                indices,
                format,
                count,
            } => (vertices, indices, *format, *count),
            #[cfg(target_arch = "wasm32")]
            MeshBuffers::Gl(_) => return,
        };
        pass.set_vertex_buffer(0, vertices.slice(..));
        pass.set_index_buffer(indices.slice(..), format);
        pass.draw_indexed(0..count, 0, 0..n);
    }
}
fn run_end<T>(draws: &[Draw<'_>], slots: &[T], start: usize, index: impl Fn(&T) -> usize) -> usize {
    let first = draws[index(&slots[start])];
    let mut end = start + 1;
    while end < slots.len() {
        let next = draws[index(&slots[end])];
        if first.transparent != next.transparent || !std::ptr::eq(first.mesh, next.mesh) {
            break;
        }
        end += 1;
    }
    end
}
// A material occupies 8x8 texels. Stop at 1x1 per material so neither
// colour nor the water/emission flags in alpha can bleed across tiles.
fn material_mips(atlas: &[u8]) -> Vec<u8> {
    assert_eq!(atlas.len(), 128 * 128 * 4);
    let mut levels = Vec::with_capacity((128 * 128 + 64 * 64 + 32 * 32 + 16 * 16) * 4);
    levels.extend_from_slice(atlas);
    for side in [128, 64, 32] {
        let start = levels.len() - side * side * 4;
        for y in (0..side).step_by(2) {
            for x in (0..side).step_by(2) {
                for channel in 0..4 {
                    let i = start + (y * side + x) * 4 + channel;
                    let a = u16::from(levels[i]) + u16::from(levels[i + 4]);
                    let j = i + side * 4;
                    let b = u16::from(levels[j]) + u16::from(levels[j + 4]);
                    levels.push(((a + b + 2) / 4) as u8);
                }
            }
        }
    }
    levels
}

#[test]
fn material_mips_stop_at_individual_tiles() {
    let mut base = vec![0; 128 * 128 * 4];
    for (i, rgba) in base.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let tile = (i % 128 / 8 + i / 1024 * 16) as u8;
        rgba.copy_from_slice(&[
            tile,
            (i % 2 * 200) as u8,
            255,
            if tile == 85 { 158 } else { 255 },
        ]);
    }
    let mips = material_mips(&base);
    let last = &mips[4 * (128 * 128 + 64 * 64 + 32 * 32)..];
    assert_eq!(last.len(), 16 * 16 * 4);
    for (i, rgba) in last.as_chunks::<4>().0.iter().enumerate() {
        assert_eq!(*rgba, [i as u8, 100, 255, if i == 85 { 158 } else { 255 }]);
    }
}

impl WgpuRenderer {
    /// Finish the cloud deck before a still capture instead of spreading its
    /// generation over the next several frames.
    pub fn prewarm_sky(&mut self, camera: &Camera) {
        if let Some(sky) = self.sky.get_mut() {
            sky.get_mut()
                .unwrap()
                .warm(&self.device, &self.queue, camera);
        }
    }
    pub fn device(&self) -> &Device {
        &self.device
    }
    pub fn format(&self) -> TextureFormat {
        self.format
    }

    fn new(
        device: Device,
        queue: Queue,
        format: TextureFormat,
        width: u32,
        height: u32,
        atlas: &[u8],
    ) -> Self {
        let texture = device.create_texture_with_data(
            &queue,
            &TextureDescriptor {
                label: Some("material atlas"),
                size: Extent3d {
                    width: 128,
                    height: 128,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 4,
                sample_count: 1,
                dimension: TextureDimension::D2,
                format: TextureFormat::Rgba8Unorm,
                usage: TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            },
            util::TextureDataOrder::LayerMajor,
            &material_mips(atlas),
        );
        let atlas_sampler = device.create_sampler(&SamplerDescriptor {
            label: Some("voxel atlas"),
            mipmap_filter: MipmapFilterMode::Linear,
            lod_max_clamp: 3.,
            ..Default::default()
        });
        let view = texture.create_view(&Default::default());
        let uniform = device.create_buffer(&BufferDescriptor {
            label: Some("frame"),
            size: size_of::<Uniform>() as u64,
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let shader = device.create_shader_module(include_wgsl!("voxel.wgsl"));
        let layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: None,
            entries: &[
                BindGroupLayoutEntry {
                    binding: 0,
                    visibility: ShaderStages::VERTEX_FRAGMENT,
                    ty: BindingType::Buffer {
                        ty: BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                BindGroupLayoutEntry {
                    binding: 1,
                    visibility: ShaderStages::FRAGMENT,
                    ty: BindingType::Texture {
                        sample_type: TextureSampleType::Float { filterable: true },
                        view_dimension: TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                BindGroupLayoutEntry {
                    binding: 2,
                    visibility: ShaderStages::FRAGMENT,
                    ty: BindingType::Sampler(SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let bindings = device.create_bind_group(&BindGroupDescriptor {
            label: None,
            layout: &layout,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: uniform.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: BindingResource::TextureView(&view),
                },
                BindGroupEntry {
                    binding: 2,
                    resource: BindingResource::Sampler(&atlas_sampler),
                },
            ],
        });
        let frame_layout = layout;
        let shadow_layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("directional texture"),
            entries: &[
                BindGroupLayoutEntry {
                    binding: 0,
                    visibility: ShaderStages::FRAGMENT,
                    ty: BindingType::Texture {
                        sample_type: TextureSampleType::Depth,
                        view_dimension: TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                BindGroupLayoutEntry {
                    binding: 1,
                    visibility: ShaderStages::FRAGMENT,
                    ty: BindingType::Sampler(SamplerBindingType::Comparison),
                    count: None,
                },
            ],
        });
        let layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: None,
            bind_group_layouts: &[Some(&frame_layout), Some(&shadow_layout)],
            immediate_size: 0,
        });
        let caster_layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: None,
            bind_group_layouts: &[Some(&frame_layout)],
            immediate_size: 0,
        });
        let pipeline = |water: bool, shadow: bool, wire: bool, lines: bool| {
            device.create_render_pipeline(&RenderPipelineDescriptor {
                label: Some(if water { "fluid" } else { "solid" }),
                layout: Some(if shadow { &caster_layout } else { &layout }),
                vertex: VertexState {
                    module: &shader,
                    entry_point: Some(if shadow { "shadow_vertex" } else { "vertex" }),
                    compilation_options: Default::default(),
                    buffers: &[
                        VertexBufferLayout {
                            array_stride: 8,
                            step_mode: VertexStepMode::Vertex,
                            attributes: &vertex_attr_array![0=>Uint8x4,1=>Uint8x4],
                        },
                        VertexBufferLayout {
                            array_stride: INSTANCE_STRIDE,
                            step_mode: VertexStepMode::Instance,
                            attributes: &vertex_attr_array![2=>Float32x4,3=>Float32x4,4=>Float32x4],
                        },
                    ],
                },
                fragment: (!shadow).then_some(FragmentState {
                    module: &shader,
                    entry_point: Some(if lines { "lines" } else { "fragment" }),
                    compilation_options: Default::default(),
                    targets: &[Some(ColorTargetState {
                        format,
                        blend: water.then_some(BlendState::ALPHA_BLENDING),
                        write_mask: ColorWrites::ALL,
                    })],
                }),
                primitive: PrimitiveState {
                    topology: if wire {
                        PrimitiveTopology::LineList
                    } else {
                        PrimitiveTopology::TriangleList
                    },
                    cull_mode: if water { None } else { Some(Face::Back) },
                    ..Default::default()
                },
                depth_stencil: Some(DepthStencilState {
                    format: DEPTH,
                    depth_write_enabled: Some(!water),
                    depth_compare: Some(CompareFunction::Less),
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                multisample: Default::default(),
                multiview_mask: None,
                cache: None,
            })
        };
        Self {
            format,
            solid: pipeline(false, false, false, false),
            wire: pipeline(false, false, true, false),
            lines: pipeline(false, false, true, true),
            wireframe: false,
            water: pipeline(true, false, false, false),
            shadow_pass: pipeline(false, true, false, false),
            shadow: ShadowMap::new(&device, ShadowQuality::default(), shadow_layout),
            sky: OnceLock::new(),
            quad_indices: OnceLock::new(),
            casters: vec![],
            shader,
            frame_layout,
            bindings,
            uniform,
            instances: transforms(&device, 512),
            transforms: vec![],
            depth: depth(&device, width, height),
            width,
            height,
            device,
            queue,
            visible: vec![],
        }
    }
    pub fn set_sky(&self, frame: SkyFrame, assets: impl FnOnce() -> Assets) {
        let dome = self.sky.get_or_init(|| {
            Mutex::new(Dome::new(
                self,
                assets(),
                frame,
                &self.frame_layout,
                &self.shader,
            ))
        });
        dome.lock().unwrap().frame = frame;
    }
    pub fn upload(&self, mesh: &Mesh) -> Option<GpuMesh> {
        GpuMesh::upload(&self.device, &self.queue, mesh, Some(&self.quad_indices))
    }
    fn draw(
        &mut self,
        view: &TextureView,
        camera: &Camera,
        draws: &[Draw],
        ui: Option<&mut crate::ui::Ui>,
        #[cfg(not(target_arch = "wasm32"))] timer: Option<&profile::Timer>,
    ) -> usize {
        let mut calls = 0;
        let vp = camera.matrix(self.width as f32 / self.height as f32);
        let sun = camera.sun.try_normalize().unwrap_or(Vec3::Y);
        let shadow = self.shadow.camera(camera, sun, vp);
        let sky_vp =
            glam::camera::rh::proj::directx::perspective(
                camera.fov,
                self.width as f32 / self.height as f32,
                1.,
                4096.,
            ) * glam::camera::rh::view::look_to_mat4(camera.eye, camera.forward, camera.up());
        let dome = self.sky.get_mut().map(|d| d.get_mut().unwrap());
        let atmosphere = dome.as_ref().map_or_else(SkyFrame::default, |s| s.frame);
        let light = atmosphere.lighting;
        // Compact disabled slots once per frame. Precompute radiance and the
        // inverse squared radius instead of dividing at every fragment.
        let mut lights = [[0.; 4]; MAX_LIGHTS];
        let mut colors = [[0.; 4]; MAX_LIGHTS];
        let mut range = 0_f32;
        let mut count = 0;
        for p in light.active_points() {
            lights[count] = p.position.extend(1. / (p.radius * p.radius)).to_array();
            colors[count] = (p.color * p.intensity).extend(0.).to_array();
            range = range.max(camera.eye.distance(p.position) + p.radius);
            count += 1;
        }
        let frame = Uniform {
            vp: vp.to_cols_array(),
            eye_time: camera.eye.extend(camera.time).to_array(),
            grass_contact: camera.grass_uniform(),
            sun_fog: sun.extend(camera.far).to_array(),
            display_sky: Vec3::from_array(camera.sky.map(|c| {
                if c <= 0.0031308 {
                    12.92 * c
                } else {
                    1.055 * c.powf(1. / 2.4) - 0.055
                }
            }))
            .extend(0.)
            .to_array(),
            sky: [
                camera.sky[0],
                camera.sky[1],
                camera.sky[2],
                f32::from(light.submerged),
            ],
            sky_vp: sky_vp.to_cols_array(),
            light_vp: shadow
                .as_ref()
                .map_or(Mat4::IDENTITY, |s| s.vp)
                .to_cols_array(),
            shadow: shadow.as_ref().map_or([0.; 4], |s| s.params),
            // Beyond the farthest sphere, skip the whole local-light loop.
            ambient: light.ambient.extend(range).to_array(),
            direct: light.direct.extend(light.intensity).to_array(),
            fog: [
                light.fog_density,
                light.fog_falloff,
                light.fog_base,
                light.scattering,
            ],
            star: [
                atmosphere.star_alpha,
                atmosphere.rotation.cos(),
                atmosphere.rotation.sin(),
                count as f32,
            ],
            lights,
            colors,
        };
        self.queue
            .write_buffer(&self.uniform, 0, bytemuck::bytes_of(&frame));
        self.casters.clear();
        visible_draws(vp, camera, draws, &mut self.visible, |i, d| {
            if !d.transparent
                && !d.mesh.lines
                && shadow.as_ref().is_some_and(|s| s.casts(d.center, d.radius))
            {
                self.casters.push(i);
            }
        });
        if self.casters.iter().any(|&i| draws[i].mesh.shared) {
            self.casters
                .sort_unstable_by_key(|&i| draws[i].mesh.batch_key());
        }
        self.transforms.clear();
        for &(i, _) in &self.visible {
            let d = draws[i];
            self.transforms.push(d.transform());
        }
        for &i in &self.casters {
            let d = draws[i];
            self.transforms.push(d.transform());
        }
        if self.transforms.len() as u64 * INSTANCE_STRIDE > self.instances.size() {
            self.instances = transforms(&self.device, self.transforms.len().next_power_of_two());
        }
        if !self.transforms.is_empty() {
            self.queue
                .write_buffer(&self.instances, 0, bytemuck::cast_slice(&self.transforms));
        }
        let mut encoder = self.device.create_command_encoder(&Default::default());
        let dome = dome.map(|d| {
            d.prepare(&self.device, &self.queue, camera, sky_vp, shadow.as_ref());
            &*d
        });
        if shadow.is_some() {
            let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
                label: Some("sun depth"),
                #[cfg(not(target_arch = "wasm32"))]
                timestamp_writes: timer.map(|t| t.pass(0)),
                depth_stencil_attachment: Some(RenderPassDepthStencilAttachment {
                    view: &self.shadow.view,
                    depth_ops: Some(Operations {
                        load: LoadOp::Clear(1.),
                        store: StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                ..Default::default()
            });
            pass.set_pipeline(&self.shadow_pass);
            pass.set_bind_group(0, &self.bindings, &[]);
            let mut slot = 0;
            while slot < self.casters.len() {
                let i = self.casters[slot];
                let end = run_end(draws, &self.casters, slot, |&i| i);
                pass.set_vertex_buffer(
                    1,
                    self.instances
                        .slice((slot + self.visible.len()) as u64 * INSTANCE_STRIDE..),
                );
                draws[i].mesh.draw_instances(&mut pass, (end - slot) as u32);
                calls += 1;
                slot = end;
            }
            if let Some(s) = dome {
                s.shadows(&mut pass);
            }
        }
        let [r, g, b] = camera.sky.map(f64::from);
        let mut load = LoadOp::Clear(Color { r, g, b, a: 1. });
        let depth_attachment = || RenderPassDepthStencilAttachment {
            view: &self.depth,
            depth_ops: Some(Operations {
                load: LoadOp::Clear(1.),
                store: StoreOp::Discard,
            }),
            stencil_ops: None,
        };
        let color_attachment = |load| RenderPassColorAttachment {
            view,
            resolve_target: None,
            depth_slice: None,
            ops: Operations {
                load,
                store: StoreOp::Store,
            },
        };
        if let Some(s) = dome
            && !light.submerged
        {
            let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
                color_attachments: &[Some(color_attachment(load))],
                depth_stencil_attachment: Some(depth_attachment()),
                #[cfg(not(target_arch = "wasm32"))]
                timestamp_writes: timer.filter(|_| shadow.is_none()).map(|t| t.pass(0)),
                ..Default::default()
            });
            pass.set_bind_group(0, &self.bindings, &[]);
            s.draw(&mut pass);
            load = LoadOp::Load;
        }
        {
            let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
                color_attachments: &[Some(color_attachment(load))],
                depth_stencil_attachment: Some(depth_attachment()),
                #[cfg(not(target_arch = "wasm32"))]
                timestamp_writes: timer.map(|t| t.pass(2)),
                ..Default::default()
            });
            let opaque = if self.wireframe {
                &self.wire
            } else {
                &self.solid
            };
            pass.set_pipeline(opaque);
            pass.set_bind_group(0, &self.bindings, &[]);
            pass.set_bind_group(1, &self.shadow.bind, &[]);
            let mut current = opaque;
            let mut slot = 0;
            while slot < self.visible.len() {
                let i = self.visible[slot].0;
                let end = run_end(draws, &self.visible, slot, |v| v.0);
                let d = &draws[i];
                let next = if d.mesh.lines {
                    &self.lines
                } else if d.transparent && !self.wireframe {
                    &self.water
                } else {
                    opaque
                };
                if !std::ptr::eq(next, current) {
                    pass.set_pipeline(next);
                    current = next;
                }
                pass.set_vertex_buffer(1, self.instances.slice(slot as u64 * INSTANCE_STRIDE..));
                d.mesh.draw_instances(&mut pass, (end - slot) as u32);
                calls += 1;
                slot = end;
            }
        }
        if let Some(ui) = ui {
            ui.paint(
                &self.device,
                &self.queue,
                &mut encoder,
                view,
                [self.width, self.height],
            );
        }
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(t) = timer {
            t.resolve(
                &mut encoder,
                shadow.is_some() || (dome.is_some() && !light.submerged),
            );
        }
        self.queue.submit([encoder.finish()]);
        calls
    }
}
#[cfg(target_os = "android")]
mod android;

// Keep the window alive across surface loss, including NativeActivity windows
// whose lifetime is bounded by InitWindow and TerminateWindow.
trait PresentWindow: DisplayAndWindowHandle + std::fmt::Debug {
    fn size(&self) -> [u32; 2];
    fn before_present(&self) {}
}
impl PresentWindow for Window {
    fn size(&self) -> [u32; 2] {
        self.inner_size().into()
    }
    fn before_present(&self) {
        self.pre_present_notify();
    }
}
struct SurfaceState {
    instance: Instance,
    window: Arc<dyn PresentWindow>,
    surface: Surface<'static>,
    config: SurfaceConfiguration,
    #[cfg(target_arch = "wasm32")]
    device_lost: Option<Arc<OnceLock<String>>>,
}
pub struct Display {
    state: Option<SurfaceState>,
    pub renderer: Renderer,
}
impl Display {
    pub async fn open(
        window: Arc<Window>,
        atlas: &[u8],
        paths: &[Backends],
    ) -> Result<Self, String> {
        #[cfg(target_arch = "wasm32")]
        {
            use winit::platform::web::WindowExtWebSys;
            if let Some(canvas) = window.canvas()
                && canvas.get_attribute("data-renderer").as_deref() == Some("webgl1")
            {
                let gl = crate::webgl1::WebGl1::new(canvas, atlas)?;
                return Ok(Self {
                    state: None,
                    renderer: Renderer(Backend::Gl(gl)),
                });
            }
        }
        Self::open_surface(window, atlas, paths).await
    }
    async fn open_surface(
        window: Arc<dyn PresentWindow>,
        atlas: &[u8],
        paths: &[Backends],
    ) -> Result<Self, String> {
        let mut failures = Vec::new();
        for &path in paths {
            match Self::try_open(window.clone(), atlas, path).await {
                Ok(v) => return Ok(v),
                Err(e) => failures.push(format!("{path:?}: {e}")),
            }
        }
        Err(failures.join(", "))
    }
    async fn try_open(
        window: Arc<dyn PresentWindow>,
        atlas: &[u8],
        backends: Backends,
    ) -> Result<Self, String> {
        // EGL must select X11 or Wayland before creating the first surface.
        // Surfaceless instances are only appropriate for offscreen capture.
        #[cfg(not(target_arch = "wasm32"))]
        let descriptor = InstanceDescriptor::new_with_display_handle(Box::new(window.clone()));
        #[cfg(target_arch = "wasm32")]
        let descriptor = InstanceDescriptor::new_without_display_handle();
        let instance = Instance::new(InstanceDescriptor {
            backends,
            ..descriptor
        });
        let surface = instance
            .create_surface(window.clone())
            .map_err(|e| e.to_string())?;
        let adapter = instance
            .request_adapter(&RequestAdapterOptions {
                power_preference: PowerPreference::HighPerformance,
                compatible_surface: Some(&surface),
                force_fallback_adapter: false,
            })
            .await
            .map_err(|e| e.to_string())?;
        let limits = Limits::downlevel_webgl2_defaults().using_resolution(adapter.limits());
        let (device, queue) = adapter
            .request_device(&DeviceDescriptor {
                required_limits: limits,
                ..Default::default()
            })
            .await
            .map_err(|e| e.to_string())?;
        let [width, height] = window.size();
        let mut config = surface
            .get_default_config(&adapter, width.max(1), height.max(1))
            .ok_or("surface unsupported")?;
        if let Some(format) = surface
            .get_capabilities(&adapter)
            .formats
            .into_iter()
            .find(|f| f.is_srgb())
        {
            config.format = format;
        }
        // Browser swap chains expose linear canvas formats. Render through their
        // sRGB view so lighting, fog and alpha blending agree with desktop GPUs.
        #[cfg(target_arch = "wasm32")]
        let device_lost = if adapter.get_info().backend == wgpu::Backend::BrowserWebGpu {
            if !config.format.is_srgb() {
                config.view_formats.push(config.format.add_srgb_suffix());
            }
            let lost = Arc::new(OnceLock::new());
            let notify = lost.clone();
            device.set_device_lost_callback(move |_, message| {
                let _ = notify.set(format!(
                    "WebGPU device lost. Reload with WebGL 2. {message}"
                ));
            });
            Some(lost)
        } else {
            None
        };
        let format = config
            .view_formats
            .first()
            .copied()
            .unwrap_or(config.format);
        surface.configure(&device, &config);
        let renderer = WgpuRenderer::new(device, queue, format, config.width, config.height, atlas);
        eprintln!(
            "GPU {:?} {}",
            adapter.get_info().backend,
            adapter.get_info().name
        );
        Ok(Self {
            state: Some(SurfaceState {
                instance,
                window,
                surface,
                config,
                #[cfg(target_arch = "wasm32")]
                device_lost,
            }),
            renderer: Renderer(Backend::Wgpu(renderer)),
        })
    }
    pub fn resize(&mut self, width: u32, height: u32) {
        if width == 0 || height == 0 {
            return;
        }
        #[cfg(not(target_arch = "wasm32"))]
        let Backend::Wgpu(r) = &mut self.renderer.0;
        #[cfg(target_arch = "wasm32")]
        let r = match &mut self.renderer.0 {
            Backend::Wgpu(r) => r,
            #[cfg(target_arch = "wasm32")]
            Backend::Gl(gl) => return gl.resize(width, height),
        };
        let state = self.state.as_mut().unwrap();
        state.config.width = width;
        state.config.height = height;
        r.width = width;
        r.height = height;
        r.depth = depth(&r.device, width, height);
        state.surface.configure(&r.device, &state.config);
    }
    pub fn present(&mut self, camera: &Camera, draws: &[Draw]) -> Result<(), String> {
        self.present_with_ui(camera, draws, None)
    }
    pub fn present_with_ui(
        &mut self,
        camera: &Camera,
        draws: &[Draw],
        ui: Option<&mut crate::ui::Ui>,
    ) -> Result<(), String> {
        use CurrentSurfaceTexture::*;
        #[cfg(not(target_arch = "wasm32"))]
        let Backend::Wgpu(renderer) = &mut self.renderer.0;
        #[cfg(target_arch = "wasm32")]
        let renderer = match &mut self.renderer.0 {
            Backend::Wgpu(renderer) => renderer,
            #[cfg(target_arch = "wasm32")]
            Backend::Gl(gl) => return gl.present(camera, draws, ui),
        };
        let state = self.state.as_mut().unwrap();
        #[cfg(target_arch = "wasm32")]
        if let Some(reason) = state.device_lost.as_ref().and_then(|d| d.get()) {
            return Err(reason.clone());
        }
        let frame = match state.surface.get_current_texture() {
            Success(f) | Suboptimal(f) => f,
            Timeout | Occluded => return Ok(()),
            Lost | Outdated => {
                state.surface = state
                    .instance
                    .create_surface(state.window.clone())
                    .map_err(|e| e.to_string())?;
                state.surface.configure(&renderer.device, &state.config);
                return Ok(());
            }
            Validation => return Err("GPU surface validation failed".into()),
        };
        let view = frame.texture.create_view(&TextureViewDescriptor {
            format: state.config.view_formats.first().copied(),
            ..Default::default()
        });
        renderer.draw(
            &view,
            camera,
            draws,
            ui,
            #[cfg(not(target_arch = "wasm32"))]
            None,
        );
        state.window.before_present();
        frame.present();
        Ok(())
    }
}

/// Offscreen rendering with padded row readback for visual regression tests.
#[cfg(not(target_arch = "wasm32"))]
pub struct Capture {
    pub renderer: Renderer,
    target: Option<TextureView>,
    timer: Option<profile::Timer>,
}
#[cfg(not(target_arch = "wasm32"))]
impl Capture {
    pub async fn new(
        backends: Backends,
        width: u32,
        height: u32,
        atlas: &[u8],
    ) -> Result<Self, String> {
        let instance = Instance::new(InstanceDescriptor {
            backends,
            ..InstanceDescriptor::new_without_display_handle()
        });
        let adapter = instance
            .request_adapter(&RequestAdapterOptions::default())
            .await
            .map_err(|e| e.to_string())?;
        let (device, queue) = adapter
            .request_device(&DeviceDescriptor {
                required_features: adapter.features() & Features::TIMESTAMP_QUERY,
                required_limits: Limits::downlevel_webgl2_defaults()
                    .using_resolution(adapter.limits()),
                ..Default::default()
            })
            .await
            .map_err(|e| e.to_string())?;
        eprintln!(
            "GPU {:?} {}",
            adapter.get_info().backend,
            adapter.get_info().name
        );
        Ok(Self {
            target: None,
            timer: None,
            renderer: Renderer(Backend::Wgpu(WgpuRenderer::new(
                device,
                queue,
                TextureFormat::Rgba8UnormSrgb,
                width,
                height,
                atlas,
            ))),
        })
    }
    pub fn rgba(&mut self, camera: &Camera, draws: &[Draw]) -> Result<Vec<u8>, String> {
        self.rgba_with_ui(camera, draws, None)
    }
    pub fn rgba_with_ui(
        &mut self,
        camera: &Camera,
        draws: &[Draw],
        ui: Option<&mut crate::ui::Ui>,
    ) -> Result<Vec<u8>, String> {
        let Backend::Wgpu(r) = &mut self.renderer.0;
        let size = Extent3d {
            width: r.width,
            height: r.height,
            depth_or_array_layers: 1,
        };
        let texture = r.device.create_texture(&TextureDescriptor {
            label: None,
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: TextureFormat::Rgba8UnormSrgb,
            usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        r.draw(
            &texture.create_view(&Default::default()),
            camera,
            draws,
            ui,
            None,
        );
        let stride = (r.width * 4).next_multiple_of(COPY_BYTES_PER_ROW_ALIGNMENT);
        let buffer = r.device.create_buffer(&BufferDescriptor {
            label: None,
            size: stride as u64 * r.height as u64,
            usage: BufferUsages::MAP_READ | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut encoder = r.device.create_command_encoder(&Default::default());
        encoder.copy_texture_to_buffer(
            texture.as_image_copy(),
            TexelCopyBufferInfo {
                buffer: &buffer,
                layout: TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(stride),
                    rows_per_image: None,
                },
            },
            size,
        );
        r.queue.submit([encoder.finish()]);
        let (tx, rx) = std::sync::mpsc::channel();
        buffer.slice(..).map_async(MapMode::Read, move |res| {
            let _ = tx.send(res);
        });
        r.device
            .poll(PollType::wait_indefinitely())
            .map_err(|e| e.to_string())?;
        rx.recv()
            .map_err(|e| e.to_string())?
            .map_err(|e| e.to_string())?;
        let mut rgba = Vec::with_capacity(r.width as usize * r.height as usize * 4);
        for row in buffer
            .slice(..)
            .get_mapped_range()
            .chunks_exact(stride as usize)
        {
            rgba.extend_from_slice(&row[..r.width as usize * 4]);
        }
        Ok(rgba)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn shared_quad_topology_preserves_ao_and_index_limits() {
        let mut mesh = Mesh::default();
        for _ in 0..16384 {
            mesh.quad([0; 3], [1, 1], 3, crate::mesh::Face::lit(1));
        }
        assert!(quad_pattern(65536, &mesh.indices));
        assert!(!quad_pattern(65540, &mesh.indices));
        assert!(!quad_pattern(65536, &mesh.indices[1..]));
        mesh.indices[..6].copy_from_slice(&[1, 2, 3, 1, 3, 0]);
        assert!(!quad_pattern(65536, &mesh.indices));
    }

    #[test]
    fn short_indices_boundaries_and_upload_alignment() {
        let mut tmp = Vec::new();
        assert!(short_indices(65536, &[0, 1, 65535], &mut tmp));
        assert_eq!(tmp, [0, 1, 65535, 0]);
        assert!(!short_indices(65537, &[65536], &mut tmp));
        assert!(!short_indices(4, &[65536], &mut tmp));
        assert!(short_indices(3, &[1, 2], &mut tmp));
        assert_eq!(tmp, [1, 2]);
    }
    #[test]
    #[ignore = "requires a Vulkan device"]
    #[cfg(not(target_arch = "wasm32"))]
    fn shared_draws_match_reference_pixels() {
        use crate::mesh::Face;
        let mut gpu = pollster::block_on(Capture::new(
            Backends::VULKAN,
            128,
            128,
            &vec![255; 128 * 128 * 4],
        ))
        .unwrap();
        let cam = Camera {
            eye: Vec3::new(0., 2., 32.),
            grass_contact: None,
            forward: Vec3::NEG_Z,
            fov: 1.,
            far: 100.,
            time: 0.,
            sky: [0.1, 0.2, 0.3],
            sun: Vec3::Y,
            roll: 0.,
        };
        let mut mesh = Mesh::default();
        mesh.quad([0; 3], [4, 4], 5, Face::lit(1));
        let shared = gpu.renderer.upload(&mesh).unwrap().shared();
        assert_eq!(shared.bytes, 4 * 8 + 6 * 2);
        let mut wide = mesh;
        wide.vertices.resize(65537, wide.vertices[0]);
        let unique: Vec<_> = (0..4)
            .map(|_| gpu.renderer.upload(&wide).unwrap())
            .collect();
        let mk = |i: usize, m| {
            let p = Vec3::new(i as f32 * 6. - 11., 0., 0.);
            Draw {
                mesh: m,
                origin: p,
                basis: glam::Mat3::IDENTITY,
                center: p + Vec3::splat(2.),
                radius: 4.,
                transparent: false,
            }
        };
        let single: Vec<_> = unique.iter().enumerate().map(|(i, m)| mk(i, m)).collect();
        let repeated: Vec<_> = (0..4).map(|i| mk(i, &shared)).collect();
        let frame = gpu.rgba(&cam, &single).unwrap();
        assert!(
            frame
                .as_chunks::<4>()
                .0
                .iter()
                .any(|p| p[..] != frame[0..4])
        );
        assert!(gpu.rgba(&cam, &repeated).unwrap() == frame);
        let stats = gpu.profile(&cam, &repeated, None).unwrap();
        assert_eq!((stats.instances, stats.draws), (8, 2));
        gpu.renderer.set_wireframe(true);
        assert!(gpu.rgba(&cam, &single).unwrap() == gpu.rgba(&cam, &repeated).unwrap());
    }

    #[test]
    fn camera_up_applies_roll_around_forward() {
        let mut cam = Camera {
            eye: Vec3::ZERO,
            forward: Vec3::NEG_Z,
            grass_contact: None,
            fov: 1.,
            far: 100.,
            time: 0.,
            sky: [0.; 3],
            sun: Vec3::Y,
            roll: 0.,
        };
        assert_eq!(cam.up(), Vec3::Y);
        cam.roll = 0.25;
        let up = cam.up();
        let right = cam.forward.cross(Vec3::Y).normalize();
        assert!((up.length() - 1.).abs() < 1e-5);
        assert!(up.dot(cam.forward).abs() < 1e-5);
        assert!(up.dot(right) > 0.2);
    }
}
