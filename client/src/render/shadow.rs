//! A camera-centred directional map, independent of the terrain draw distance.
use super::*;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ShadowQuality {
    Off,
    Low,
    #[default]
    Medium,
    High,
}
impl ShadowQuality {
    /// World units from the camera to the end of the fade.
    pub fn distance(self) -> f32 {
        match self {
            Self::Off => 0.,
            Self::Low => 256.,
            Self::Medium => 512.,
            Self::High => 896.,
        }
    }

    fn resolution(self) -> u32 {
        match self {
            // The main pipeline needs a valid comparison binding even when
            // all shadow lookups and the depth pass are disabled.
            Self::Off => 1,
            Self::Low => 1024,
            Self::Medium => 1792,
            Self::High => 3072,
        }
    }
}

pub(super) struct ShadowMap {
    pub quality: ShadowQuality,
    pub layout: BindGroupLayout,
    pub view: TextureView,
    pub bind: BindGroup,
}

impl ShadowMap {
    pub fn new(device: &Device, quality: ShadowQuality, layout: BindGroupLayout) -> Self {
        let size = quality
            .resolution()
            .min(device.limits().max_texture_dimension_2d);
        let view = device
            .create_texture(&TextureDescriptor {
                label: Some("directional depth"),
                size: Extent3d {
                    width: size,
                    height: size,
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
        let bind = device.create_bind_group(&BindGroupDescriptor {
            label: Some("directional shadow"),
            layout: &layout,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: BindingResource::TextureView(&view),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: BindingResource::Sampler(&sampler),
                },
            ],
        });
        Self {
            quality,
            layout,
            view,
            bind,
        }
    }

    pub fn camera(&self, camera: &Camera, sun: Vec3, vp: Mat4) -> Option<ShadowCamera> {
        (self.quality != ShadowQuality::Off).then(|| {
            ShadowCamera::new(
                camera.eye,
                sun,
                vp,
                self.quality.distance().min(camera.far),
                self.view.texture().width(),
                self.quality != ShadowQuality::Low,
            )
        })
    }
}

const SUNWARD: f32 = 2000.;
pub(crate) struct ShadowCamera {
    pub vp: Mat4,
    pub params: [f32; 4],
    eye: Vec3,
    sun: Vec3,
    // Side planes of the camera frustum swept towards the light.
    planes: [Vec3; 8],
    count: usize,
}

impl ShadowCamera {
    fn new(eye: Vec3, sun: Vec3, vp: Mat4, range: f32, size: u32, soft: bool) -> Self {
        let up = if sun.y.abs() > 0.999 {
            Vec3::Z
        } else {
            Vec3::Y
        };
        // Leave two guard texels on each edge. Snap in the light's basis:
        // rounding world XYZ independently makes shadows crawl at oblique angles.
        let texel = 2. * range / (size as f32 - 4.);
        let half = texel * size as f32 * 0.5;
        let mut light = glam::camera::rh::view::look_to_mat4(Vec3::ZERO, -sun, up);
        let target = light.transform_vector3(eye);
        light.w_axis.x = -(target.x / texel).round() * texel;
        light.w_axis.y = -(target.y / texel).round() * texel;
        light.w_axis.z = -target.z - SUNWARD;
        let depth = SUNWARD + half;
        let projection =
            glam::camera::rh::proj::directx::orthographic(-half, half, -half, half, 0., depth);
        let mut camera = Self {
            vp: projection * light,
            params: [
                range,
                texel,
                1. / depth,
                if soft { 0.68 / size as f32 } else { 0. },
            ],
            eye,
            sun,
            planes: [Vec3::ZERO; 8],
            count: 0,
        };

        // Keep camera sides facing the light. Along each silhouette edge
        // form a plane parallel to the light from the two adjacent normals.
        // Thus even a caster behind the eye can shade a visible receiver.
        let [left, right, bottom, top, _, _] = frustum(vp).map(|p| p.truncate());
        let mut add = |p: Vec3| {
            camera.planes[camera.count] = p;
            camera.count += 1;
        };
        for p in [left, right, bottom, top] {
            if p.dot(sun) >= 0. {
                add(p);
            }
        }
        for a in [left, right] {
            for b in [bottom, top] {
                let (u, v) = (a.dot(sun), b.dot(sun));
                if u * v < 0. {
                    add((a * v.abs() + b * u.abs()).normalize());
                }
            }
        }
        camera
    }

    pub fn casts(&self, center: Vec3, radius: f32) -> bool {
        let delta = center - self.eye;
        let radius = radius + self.params[1] * 2.;
        // The entire receiver sphere swept along the light direction is
        // a capsule. Reject corners and terrain beneath the receivers first.
        let to_axis = delta - self.sun * delta.dot(self.sun).clamp(0., SUNWARD);
        to_axis.length_squared() <= (self.params[0] + radius).powi(2)
            && self.planes[..self.count]
                .iter()
                .all(|n| n.dot(delta) >= -radius)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view(eye: Vec3, sun: Vec3) -> ShadowCamera {
        let camera = Camera {
            eye,
            forward: Vec3::NEG_Z,
            grass_contact: None,
            fov: std::f32::consts::FRAC_PI_2,
            far: 8192.,
            time: 0.,
            sky: [0.; 3],
            sun,
            roll: 0.,
        };
        ShadowCamera::new(eye, sun, camera.matrix(1.), 512., 1792, true)
    }

    #[test]
    fn swept_frustum_keeps_offscreen_occluders() {
        let eye = Vec3::new(1900., 2500., -2100.);
        for sun in [Vec3::Y, Vec3::new(-1., 0.1, 1.).normalize(), Vec3::NEG_Z] {
            let camera = view(eye, sun);
            for x in [-1., 0., 1.] {
                for y in [-1., 0., 1.] {
                    let receiver = eye + Vec3::new(x, y, -1.).normalize() * 512.;
                    for d in [0., 100., 500., 1400.] {
                        let p = receiver + sun * d;
                        assert!(camera.casts(p, 0.));
                        let clip = camera.vp.transform_point3(p);
                        assert!(clip.x.abs() < 1. && clip.y.abs() < 1.);
                        assert!((0. ..=1.).contains(&clip.z));
                    }
                }
            }
        }
        let camera = view(eye, Vec3::Y);
        assert!(!camera.casts(eye + Vec3::new(0., 0., 40.), 8.));
        assert!(!camera.casts(eye + Vec3::new(0., -600., -600.), 100.));
        assert!(!camera.casts(eye + Vec3::new(511., 0., -511.), 100.));
        assert!(camera.casts(eye + Vec3::new(0., 1000., -540.), 40.));
    }

    #[test]
    fn translation_moves_projection_by_whole_texels() {
        let sun = Vec3::new(-1., 0.6, 0.9).normalize();
        let uv = |eye| view(eye, sun).vp.w_axis.truncate().truncate() * 896.;
        let diff = uv(Vec3::new(2.1, 1.4, -0.5)) - uv(Vec3::ZERO);
        assert!((diff - diff.round()).abs().max_element() < 0.0001);
    }

    #[test]
    #[ignore = "requires a Vulkan device"]
    #[cfg(not(target_arch = "wasm32"))]
    fn changing_quality_updates_depth_and_skips_disabled_pass() {
        use crate::mesh::Face;
        let mut gpu = pollster::block_on(Capture::new(
            Backends::VULKAN,
            128,
            128,
            &vec![255; 128 * 128 * 4],
        ))
        .unwrap();
        let camera = Camera {
            eye: Vec3::new(64., 72., 90.),
            forward: Vec3::new(0., -72., -26.).normalize(),
            grass_contact: None,
            fov: 1.,
            far: 8192.,
            time: 0.,
            sky: [0.1; 3],
            sun: Vec3::new(1., 1., 0.).normalize(),
            roll: 0.,
        };
        // A floating square casts a shadow onto the floor to its left.
        let mut mesh = Mesh::default();
        mesh.quad([0; 3], [128; 2], 3, Face::lit(1));
        mesh.quad([70, 24, 58], [12; 2], 3, Face::lit(1));
        let mesh = gpu.renderer.upload(&mesh).unwrap();
        let scene = [Draw {
            mesh: &mesh,
            origin: Vec3::ZERO,
            center: Vec3::new(64., 12., 64.),
            radius: 96.,
            basis: glam::Mat3::IDENTITY,
            transparent: false,
        }];
        use ShadowQuality::*;
        gpu.renderer.set_shadow_quality(Off);
        let reference = gpu.rgba(&camera, &scene).unwrap();
        let stats = gpu.profile(&camera, &scene, None).unwrap();
        assert_eq!(stats.draws, 1);
        assert_eq!(stats.gpu_scene, stats.geometry);
        assert!(stats.shadow.is_none_or(|d| d.is_zero()));
        for quality in [Low, Medium, High] {
            gpu.renderer.set_shadow_quality(quality);
            let pixels = gpu.rgba(&camera, &scene).unwrap();
            let darker = reference
                .as_chunks::<4>()
                .0
                .iter()
                .zip(pixels.as_chunks::<4>().0.iter())
                .filter(|(a, b)| a[0].saturating_sub(b[0]) > 50)
                .count();
            assert!((120..600).contains(&darker), "{quality:?}: {darker} pixels");
            assert_eq!(gpu.profile(&camera, &scene, None).unwrap().draws, 2);
        }
        gpu.renderer.set_shadow_quality(Off);
        assert!(gpu.rgba(&camera, &scene).unwrap() == reference);
    }
}
