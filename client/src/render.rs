use crate::{
    mesh::Mesh,
    sky::{Assets, Dome, SkyFrame},
};
use glam::{Mat4, Vec3, Vec4};
use std::sync::Arc;
use std::sync::{Mutex, OnceLock};
pub use wgpu::Backends;
use wgpu::util::DeviceExt;
use wgpu::*;
use winit::window::Window;

#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
#[repr(C)]
struct Uniform {
    vp: [f32; 16],
    eye_time: [f32; 4],
    sun_fog: [f32; 4],
    sky: [f32; 4],
    sky_vp: [f32; 16],
    light_vp: [f32; 16],
    ambient: [f32; 4],
    direct: [f32; 4],
    fog: [f32; 4],
    star: [f32; 4],
    lights: [[f32; 4]; 4],
    colors: [[f32; 4]; 4],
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
}
impl Camera {
    pub(crate) fn grass_uniform(&self) -> [f32; 4] {
        self.grass_contact
            .map_or([0.; 4], |p| p.extend(1.).to_array())
    }
    pub fn matrix(&self, aspect: f32) -> Mat4 {
        glam::camera::rh::proj::directx::perspective(self.fov, aspect, 0.18, self.far)
            * glam::camera::rh::view::look_to_mat4(self.eye, self.forward, Vec3::Y)
    }
}
pub(crate) enum MeshBuffers {
    Wgpu {
        vertices: Buffer,
        indices: Buffer,
        count: u32,
    },
    #[cfg(target_arch = "wasm32")]
    Gl(crate::webgl1::Buffers),
}
pub struct GpuMesh {
    pub(crate) lines: bool,
    pub(crate) buffers: MeshBuffers,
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
    eye: Vec3,
    draws: &[Draw],
    visible: &mut Vec<(usize, f32)>,
    mut visit: impl FnMut(usize, &Draw),
) {
    let planes = frustum(vp);
    visible.clear();
    for (i, d) in draws.iter().enumerate() {
        visit(i, d);
        if planes
            .iter()
            .all(|p| p.dot(d.center.extend(1.)) >= -d.radius)
        {
            visible.push((i, d.center.distance_squared(eye)));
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
                    da.total_cmp(&db)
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
    frame_layout: BindGroupLayout,
    shader: ShaderModule,
    shadow_view: TextureView,
    shadow_pass: RenderPipeline,
    shadow_bind: BindGroup,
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
impl GpuMesh {
    pub(crate) fn new(device: &Device, _queue: &Queue, mesh: &Mesh) -> Option<GpuMesh> {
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
        let indices = create(bytemuck::cast_slice(&mesh.indices), BufferUsages::INDEX);
        Some(GpuMesh {
            lines: false,
            bytes: vertices.size() + indices.size(),
            buffers: MeshBuffers::Wgpu {
                vertices,
                indices,
                count: mesh.indices.len() as u32,
            },
        })
    }

    pub(crate) fn draw(&self, pass: &mut RenderPass<'_>) {
        let (vertices, indices, count) = match &self.buffers {
            MeshBuffers::Wgpu {
                vertices,
                indices,
                count,
            } => (vertices, indices, *count),
            #[cfg(target_arch = "wasm32")]
            MeshBuffers::Gl(_) => return,
        };
        pass.set_vertex_buffer(0, vertices.slice(..));
        pass.set_index_buffer(indices.slice(..), IndexFormat::Uint32);
        pass.draw_indexed(0..count, 0, 0..1);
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
        assert_eq!(atlas.len(), 128 * 128 * 4);
        let texture = device.create_texture_with_data(
            &queue,
            &TextureDescriptor {
                label: Some("material atlas"),
                size: Extent3d {
                    width: 128,
                    height: 128,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: TextureDimension::D2,
                format: TextureFormat::Rgba8UnormSrgb,
                usage: TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            },
            util::TextureDataOrder::LayerMajor,
            atlas,
        );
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
                        sample_type: TextureSampleType::Float { filterable: false },
                        view_dimension: TextureViewDimension::D2,
                        multisampled: false,
                    },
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
            ],
        });
        let frame_layout = layout;
        let shadow_view = device
            .create_texture(&TextureDescriptor {
                label: Some("directional depth"),
                size: Extent3d {
                    width: 2048,
                    height: 2048,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: TextureDimension::D2,
                format: DEPTH,
                usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            })
            .create_view(&Default::default());
        let sampler = device.create_sampler(&SamplerDescriptor {
            compare: Some(CompareFunction::LessEqual),
            min_filter: FilterMode::Linear,
            mag_filter: FilterMode::Linear,
            ..Default::default()
        });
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
        let shadow_bind = device.create_bind_group(&BindGroupDescriptor {
            label: None,
            layout: &shadow_layout,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: BindingResource::TextureView(&shadow_view),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: BindingResource::Sampler(&sampler),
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
            shadow_bind,
            shadow_view,
            sky: OnceLock::new(),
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
        GpuMesh::new(&self.device, &self.queue, mesh)
    }
    fn draw(
        &mut self,
        view: &TextureView,
        camera: &Camera,
        draws: &[Draw],
        ui: Option<&mut crate::ui::Ui>,
    ) {
        let vp = camera.matrix(self.width as f32 / self.height as f32);
        let sun = camera.sun.try_normalize().unwrap_or(Vec3::Y);
        let snap = 1200. / 2048.;
        let target = (camera.eye / snap).floor() * snap;
        let up = if sun.y.abs() > 0.999 {
            Vec3::Z
        } else {
            Vec3::Y
        };
        let light_vp =
            glam::camera::rh::proj::directx::orthographic(-600., 600., -600., 600., 1., 4500.)
                * glam::camera::rh::view::look_to_mat4(target + sun * 2000., -sun, up);
        let sky_vp = glam::camera::rh::proj::directx::perspective(
            camera.fov,
            self.width as f32 / self.height as f32,
            1.,
            4096.,
        ) * glam::camera::rh::view::look_to_mat4(camera.eye, camera.forward, Vec3::Y);
        let dome = self.sky.get_mut().map(|d| d.get_mut().unwrap());
        let atmosphere = dome.as_ref().map_or_else(SkyFrame::default, |s| s.frame);
        let light = atmosphere.lighting;
        let frame = Uniform {
            vp: vp.to_cols_array(),
            eye_time: camera.eye.extend(camera.time).to_array(),
            grass_contact: camera.grass_uniform(),
            sun_fog: sun.extend(camera.far).to_array(),
            sky: [
                camera.sky[0],
                camera.sky[1],
                camera.sky[2],
                f32::from(light.submerged),
            ],
            sky_vp: sky_vp.to_cols_array(),
            light_vp: light_vp.to_cols_array(),
            ambient: light.ambient.extend(0.).to_array(),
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
                0.,
            ],
            lights: light.points.map(|p| p.position.extend(p.radius).to_array()),
            colors: light.points.map(|p| p.color.extend(p.intensity).to_array()),
        };
        self.queue
            .write_buffer(&self.uniform, 0, bytemuck::bytes_of(&frame));
        let sun_planes = frustum(light_vp);
        self.casters.clear();
        visible_draws(vp, camera.eye, draws, &mut self.visible, |i, d| {
            if !d.transparent
                && !d.mesh.lines
                && sun_planes
                    .iter()
                    .all(|p| p.dot(d.center.extend(1.)) >= -d.radius)
            {
                self.casters.push(i);
            }
        });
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
            d.prepare(&self.device, &self.queue, camera, sky_vp, light_vp);
            &*d
        });
        {
            let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
                label: Some("sun depth"),
                depth_stencil_attachment: Some(RenderPassDepthStencilAttachment {
                    view: &self.shadow_view,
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
            for (slot, &i) in self.casters.iter().enumerate() {
                pass.set_vertex_buffer(
                    1,
                    self.instances
                        .slice((slot + self.visible.len()) as u64 * INSTANCE_STRIDE..),
                );
                draws[i].mesh.draw(&mut pass);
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
                ..Default::default()
            });
            let opaque = if self.wireframe {
                &self.wire
            } else {
                &self.solid
            };
            pass.set_pipeline(opaque);
            pass.set_bind_group(0, &self.bindings, &[]);
            pass.set_bind_group(1, &self.shadow_bind, &[]);
            let mut current = opaque;
            for (slot, &(i, _)) in self.visible.iter().enumerate() {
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
                d.mesh.draw(&mut pass);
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
        self.queue.submit([encoder.finish()]);
    }
}
struct SurfaceState {
    instance: Instance,
    window: Arc<Window>,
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
        window: Arc<Window>,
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
        let size = window.inner_size();
        let mut config = surface
            .get_default_config(&adapter, size.width.max(1), size.height.max(1))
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
        renderer.draw(&view, camera, draws, ui);
        state.window.pre_present_notify();
        frame.present();
        Ok(())
    }
}

/// Offscreen rendering with padded row readback for visual regression tests.
#[cfg(not(target_arch = "wasm32"))]
pub struct Capture {
    pub renderer: Renderer,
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
        r.draw(&texture.create_view(&Default::default()), camera, draws, ui);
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
