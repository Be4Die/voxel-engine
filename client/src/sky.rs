//! Static celestial meshes and a moving, lazily generated deck of voxel clouds.
use crate::{
    mesh::{Mesh, Mesher},
    render::{Camera, GpuMesh, WgpuRenderer},
};
use glam::{Mat4, Vec3};
use std::collections::HashMap;
use wgpu::{util::DeviceExt, *};

/// Sorted by importance. The WebGL 1 fallback takes the first six.
/// Keep the uniform array lengths in voxel.wgsl in sync.
pub const MAX_LIGHTS: usize = 24;
pub type Lights = [Light; MAX_LIGHTS];

#[derive(Clone, Copy, Debug, Default)]
pub struct Light {
    pub position: Vec3,
    pub radius: f32,
    pub color: Vec3,
    pub intensity: f32,
}
#[derive(Clone, Copy, Debug)]
pub struct Lighting {
    pub ambient: Vec3,
    pub direct: Vec3,
    pub intensity: f32,
    pub submerged: bool,
    pub fog_density: f32,
    pub fog_falloff: f32,
    pub fog_base: f32,
    pub scattering: f32,
    pub points: Lights,
}
impl Lighting {
    pub(crate) fn active_points(&self) -> impl Iterator<Item = &Light> {
        self.points
            .iter()
            .filter(|p| p.radius > 0. && p.intensity > 0.)
    }
}
impl Default for Lighting {
    fn default() -> Self {
        Self {
            ambient: Vec3::splat(0.35),
            direct: Vec3::ONE,
            intensity: 1.,
            submerged: false,
            fog_density: 0.,
            fog_falloff: 0.,
            fog_base: 0.,
            scattering: 0.,
            points: Default::default(),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, bytemuck::Pod, bytemuck::Zeroable)]
#[repr(C)]
pub struct Sprite {
    pub position_size: [f32; 4],
    pub color: [f32; 4],
    /// Twinkle frequency and phase. A zero frequency selects a radial halo.
    pub pulse: [f32; 2],
}
pub struct CloudLayer {
    pub height: f32,
    pub wind: [f32; 2],
    pub radius: i32,
    pub tile_size: f32,
    pub budget: usize,
    pub build: fn([i32; 2], &mut Mesher, &mut Mesh),
}
pub struct Assets {
    /// Vertex bytes 4..8 store RGBA colours for unlit sky models.
    pub bodies: Vec<Mesh>,
    pub stars: Vec<Sprite>,
    pub clouds: CloudLayer,
}
#[derive(Clone, Copy, Debug)]
pub struct SkyFrame {
    pub lighting: Lighting,
    pub rotation: f32,
    pub star_alpha: f32,
    pub transforms: [Option<Mat4>; 2],
    pub halos: [Sprite; 9],
    pub halo_count: usize,
}
impl Default for SkyFrame {
    fn default() -> Self {
        Self {
            lighting: Lighting::default(),
            rotation: 0.,
            star_alpha: 0.,
            transforms: [None; 2],
            halos: [Sprite::default(); 9],
            halo_count: 0,
        }
    }
}
impl SkyFrame {
    pub fn glow(&mut self, position: Vec3, size: f32, color: [f32; 4]) {
        if self.halo_count < self.halos.len() && color[3] > 0. {
            self.halos[self.halo_count] = Sprite {
                position_size: position.extend(size).to_array(),
                color,
                pulse: [0.; 2],
            };
            self.halo_count += 1;
        }
    }
}

type Key = [i32; 2];
struct Clouds {
    config: CloudLayer,
    tiles: HashMap<Key, Option<GpuMesh>>,
    offsets: Vec<Key>,
    center: Key,
    next: usize,
    mesher: Mesher,
    mesh: Mesh,
}
impl Clouds {
    fn new(config: CloudLayer) -> Self {
        let r = config.radius;
        let mut offsets: Vec<Key> = (-r..=r)
            .flat_map(|x| (-r..=r).map(move |z| [x, z]))
            .collect();
        offsets.sort_unstable_by_key(|[x, z]| x * x + z * z);
        Self {
            config,
            tiles: HashMap::with_capacity(offsets.len()),
            offsets,
            center: [i32::MIN; 2],
            next: 0,
            mesher: Mesher::default(),
            mesh: Mesh::default(),
        }
    }
    fn update(&mut self, device: &Device, queue: &Queue, cam: &Camera) -> Vec3 {
        let cfg = &self.config;
        let offset = Vec3::new(cfg.wind[0] * cam.time, cfg.height, cfg.wind[1] * cam.time);
        let center = [cam.eye.x - offset.x, cam.eye.z - offset.z]
            .map(|v| (v / cfg.tile_size).floor() as i32);
        if self.center != center {
            self.center = center;
            self.next = 0;
            self.tiles.retain(|[x, z], _| {
                x.abs_diff(center[0]) <= cfg.radius as u32
                    && z.abs_diff(center[1]) <= cfg.radius as u32
            });
        }
        let mut left = cfg.budget;
        while left > 0 && self.next < self.offsets.len() {
            let [x, z] = self.offsets[self.next];
            self.next += 1;
            let key = [center[0].saturating_add(x), center[1].saturating_add(z)];
            if let std::collections::hash_map::Entry::Vacant(slot) = self.tiles.entry(key) {
                self.mesh.clear();
                (cfg.build)(key, &mut self.mesher, &mut self.mesh);
                slot.insert(GpuMesh::new(device, queue, &self.mesh));
                left -= 1;
            }
        }
        offset
    }
}

pub(crate) struct Dome {
    pub frame: SkyFrame,
    bodies: Vec<Option<GpuMesh>>,
    clouds: Clouds,
    cloud_origin: Vec3,
    stars: Buffer,
    count: u32,
    halos: Buffer,
    instances: Buffer,
    matrices: Vec<[f32; 16]>,
    visible: Vec<(Key, [bool; 2])>,
    models: RenderPipeline,
    sprites: RenderPipeline,
    cloud_shadow: RenderPipeline,
}

impl Dome {
    pub fn warm(&mut self, device: &Device, queue: &Queue, camera: &Camera) {
        let budget = std::mem::replace(&mut self.clouds.config.budget, usize::MAX);
        self.clouds.update(device, queue, camera);
        self.clouds.config.budget = budget;
    }
    pub fn new(
        renderer: &WgpuRenderer,
        assets: Assets,
        frame: SkyFrame,
        layout: &BindGroupLayout,
        shader: &ShaderModule,
    ) -> Self {
        let device = renderer.device();
        let layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("sky"),
            bind_group_layouts: &[Some(layout)],
            immediate_size: 0,
        });
        let pipeline = |name: &str, sprite: bool, shadow: bool| {
            let model_buffers = [
                VertexBufferLayout {
                    array_stride: 8,
                    step_mode: VertexStepMode::Vertex,
                    attributes: &vertex_attr_array![0=>Uint8x4,1=>Unorm8x4],
                },
                VertexBufferLayout {
                    array_stride: 64,
                    step_mode: VertexStepMode::Instance,
                    attributes: &vertex_attr_array![2=>Float32x4,3=>Float32x4,4=>Float32x4,5=>Float32x4],
                },
            ];
            let sprite_buffers = [VertexBufferLayout {
                array_stride: 40,
                step_mode: VertexStepMode::Instance,
                attributes: &vertex_attr_array![0=>Float32x4,1=>Float32x4,2=>Float32x2],
            }];
            device.create_render_pipeline(&RenderPipelineDescriptor {
                label: Some(name),
                layout: Some(&layout),
                vertex: VertexState {
                    module: shader,
                    entry_point: Some(name),
                    compilation_options: Default::default(),
                    buffers: if sprite {
                        &sprite_buffers
                    } else {
                        &model_buffers
                    },
                },
                fragment: (!shadow).then_some(FragmentState {
                    module: shader,
                    entry_point: Some(if sprite { "glow" } else { "paint_sky" }),
                    compilation_options: Default::default(),
                    targets: &[Some(ColorTargetState {
                        format: renderer.format(),
                        blend: sprite.then_some(BlendState {
                            color: BlendComponent {
                                src_factor: BlendFactor::SrcAlpha,
                                dst_factor: BlendFactor::One,
                                operation: BlendOperation::Add,
                            },
                            alpha: BlendComponent::OVER,
                        }),
                        write_mask: ColorWrites::ALL,
                    })],
                }),
                primitive: PrimitiveState {
                    cull_mode: (!sprite).then_some(Face::Back),
                    ..Default::default()
                },
                depth_stencil: Some(DepthStencilState {
                    format: crate::render::DEPTH,
                    depth_write_enabled: Some(!sprite),
                    depth_compare: Some(CompareFunction::LessEqual),
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                multisample: Default::default(),
                multiview_mask: None,
                cache: None,
            })
        };
        let dynamic = |size| {
            device.create_buffer(&BufferDescriptor {
                label: Some("sky instances"),
                size,
                usage: BufferUsages::VERTEX | BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        };
        let clouds = Clouds::new(assets.clouds);
        let count = assets.stars.len() as u32;
        let stars = device.create_buffer_init(&util::BufferInitDescriptor {
            label: Some("stars"),
            contents: bytemuck::cast_slice(&assets.stars),
            usage: BufferUsages::VERTEX,
        });
        Self {
            frame,
            models: pipeline("sky_vertex", false, false),
            sprites: pipeline("sprite", true, false),
            cloud_shadow: pipeline("cloud_shadow", false, true),
            bodies: assets.bodies.iter().map(|m| renderer.upload(m)).collect(),
            stars,
            count,
            halos: dynamic(9 * 40),
            instances: dynamic(64 * (clouds.offsets.len() as u64 + 2)),
            clouds,
            cloud_origin: Vec3::ZERO,
            matrices: vec![],
            visible: vec![],
        }
    }
    pub fn prepare(
        &mut self,
        device: &Device,
        queue: &Queue,
        camera: &Camera,
        sky_vp: Mat4,
        shadow: Option<&crate::render::shadow::ShadowCamera>,
    ) {
        self.cloud_origin = self.clouds.update(device, queue, camera);
        self.visible.clear();
        self.matrices.clear();
        for model in self.frame.transforms {
            self.matrices
                .push(model.unwrap_or(Mat4::IDENTITY).to_cols_array());
        }
        let view = crate::render::frustum(sky_vp);
        let tile = self.clouds.config.tile_size;
        for (&[x, z], mesh) in &self.clouds.tiles {
            if mesh.is_none() {
                continue;
            }
            let origin = self.cloud_origin + Vec3::new(x as f32 * tile, 0., z as f32 * tile);
            let center = (origin + Vec3::splat(tile * 0.5)).extend(1.);
            let passes = [
                !self.frame.lighting.submerged && view.iter().all(|p| p.dot(center) >= -tile),
                shadow.is_some_and(|s| s.casts(center.truncate(), tile)),
            ];
            if passes == [false, false] {
                continue;
            }
            self.visible.push(([x, z], passes));
            let mut transform = Mat4::from_translation(origin).to_cols_array();
            // The final component selects a world-space cloud, versus a
            // camera-relative celestial model. Only xyz affect the position.
            transform[15] = 0.;
            self.matrices.push(transform);
        }
        queue.write_buffer(&self.instances, 0, bytemuck::cast_slice(&self.matrices));
        if self.frame.halo_count != 0 {
            queue.write_buffer(
                &self.halos,
                0,
                bytemuck::cast_slice(&self.frame.halos[..self.frame.halo_count]),
            );
        }
    }
    fn clouds(&self, pass: &mut RenderPass<'_>, shadow: bool) {
        for (i, (key, passes)) in self.visible.iter().enumerate() {
            if !passes[usize::from(shadow)] {
                continue;
            }
            pass.set_vertex_buffer(1, self.instances.slice((i + 2) as u64 * 64..));
            self.clouds.tiles[key].as_ref().unwrap().draw(pass);
        }
    }
    pub fn shadows(&self, pass: &mut RenderPass<'_>) {
        pass.set_pipeline(&self.cloud_shadow);
        self.clouds(pass, true);
    }
    pub fn draw(&self, pass: &mut RenderPass<'_>) {
        if self.frame.lighting.submerged {
            return;
        }
        pass.set_pipeline(&self.sprites);
        if self.frame.star_alpha > 0.001 && self.count > 0 {
            pass.set_vertex_buffer(0, self.stars.slice(..));
            pass.draw(0..6, 0..self.count);
        }
        if self.frame.halo_count > 0 {
            pass.set_vertex_buffer(0, self.halos.slice(..));
            pass.draw(0..6, 0..self.frame.halo_count as u32);
        }
        pass.set_pipeline(&self.models);
        for (i, (body, transform)) in self.bodies.iter().zip(self.frame.transforms).enumerate() {
            if transform.is_some()
                && let Some(m) = body
            {
                pass.set_vertex_buffer(1, self.instances.slice(i as u64 * 64..));
                m.draw(pass);
            }
        }
        self.clouds(pass, false);
    }
}
