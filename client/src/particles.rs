//! Bounded CPU particle simulation and spatially batched voxel rendering.
use crate::{
    mesh::{Face, Mesh},
    render::{Draw, GpuMesh, Renderer},
};
use glam::Vec3;
use std::collections::HashMap;

#[derive(Clone, Copy, Debug)]
pub struct Particle {
    pub pos: Vec3,
    pub vel: Vec3,
    pub life: f32,
    pub size: f32,
    pub gravity: f32,
    pub drag: f32,
    /// Horizontal sway amplitude, frequency and initial phase.
    pub sway: [f32; 3],
    /// Atlas materials for the initial, middle and final stages.
    pub materials: [u8; 3],
}
impl Default for Particle {
    fn default() -> Self {
        Self {
            pos: Vec3::ZERO,
            vel: Vec3::ZERO,
            life: 1.,
            size: 1.,
            gravity: 9.8,
            drag: 0.,
            sway: [0.; 3],
            materials: [1; 3],
        }
    }
}
struct Live {
    state: Particle,
    age: f32,
}
#[derive(Default)]
struct Batch {
    origin: Vec3,
    scale: f32,
    mesh: Mesh,
    gpu: Option<GpuMesh>,
}

pub struct Particles {
    live: Vec<Live>,
    capacity: usize,
    batches: Vec<Batch>,
    lookup: HashMap<([i32; 3], bool), usize>,
}
impl Particles {
    pub fn new(capacity: usize) -> Self {
        Self {
            live: Vec::with_capacity(capacity),
            capacity,
            batches: vec![],
            lookup: HashMap::new(),
        }
    }
    pub fn len(&self) -> usize {
        self.live.len()
    }
    pub fn is_empty(&self) -> bool {
        self.live.is_empty()
    }
    pub fn emit(&mut self, state: Particle) -> bool {
        if self.len() >= self.capacity
            || state.life <= 0.
            || state.size <= 0.
            || !state.pos.is_finite()
            || !state.vel.is_finite()
        {
            return false;
        }
        self.live.push(Live { state, age: 0. });
        true
    }
    pub fn update(&mut self, dt: f32) {
        self.live.retain_mut(|p| {
            p.age += dt;
            let s = &mut p.state;
            if p.age >= s.life {
                return false;
            }
            let [amp, freq, phase] = s.sway;
            let mut v = s.vel;
            if amp > 0. {
                v.x += (phase + p.age * freq).sin() * amp;
                v.z += (phase * 1.3 + p.age * freq * 0.7).cos() * amp * 0.7;
            }
            s.pos += v * dt;
            s.vel.y -= s.gravity * dt;
            if s.drag > 0. {
                s.vel.x -= s.vel.x * s.drag * dt;
                s.vel.z -= s.vel.z * s.drag * dt;
                s.vel.y = s.vel.y.max(-1.5);
            }
            s.pos.is_finite()
        });
    }
    fn build(&mut self) {
        self.lookup.clear();
        // Keep a margin of eight voxels for the largest particle in each
        // direction so that every vertex fits the renderer's packed layout.
        for p in &self.live {
            let s = &p.state;
            // Small sparks share a finer grid to avoid snapping a trail onto
            // the nearest whole voxel or inflating it to a full-size cube.
            let fine = s.size < 1.;
            let resolution = if fine { 8. } else { 1. };
            let key = (s.pos * (resolution / 238.)).round().as_ivec3().to_array();
            let next = self.lookup.len();
            let i = *self.lookup.entry((key, fine)).or_insert(next);
            if i == next {
                if i == self.batches.len() {
                    self.batches.push(Batch::default())
                }
                let b = &mut self.batches[i];
                b.scale = 1. / resolution;
                b.origin = Vec3::from_array(key.map(|x| x as f32 * 238. - 127.)) * b.scale;
                b.mesh.clear();
            }
            let b = &mut self.batches[i];
            let t = p.age / s.life;
            let size = (s.size * resolution * (1. - t * t * 0.65))
                .round()
                .clamp(1., 15.) as u8;
            let face = Face::lit(s.materials[((t * 3.) as usize).min(2)]);
            let local = ((s.pos - b.origin) * resolution - Vec3::splat(size as f32 * 0.5))
                .round()
                .to_array()
                .map(|x| (x as u8).min(255 - size));
            for d in 0..6 {
                let mut pos = local;
                if d % 2 != 0 {
                    pos[d / 2] += size;
                }
                b.mesh.quad(pos, [size; 2], d, face);
            }
        }
        // Do not retain GPU allocations for cells that have dispersed.
        self.batches.truncate(self.lookup.len());
    }
    pub fn draw<'a>(&'a mut self, renderer: &Renderer, out: &mut Vec<Draw<'a>>) {
        self.build();
        for b in &mut self.batches {
            b.gpu = renderer.upload(&b.mesh);
            if let Some(mesh) = &b.gpu {
                out.push(Draw {
                    mesh,
                    origin: b.origin,
                    basis: glam::Mat3::IDENTITY * b.scale,
                    center: b.origin + Vec3::splat(127. * b.scale),
                    radius: 222. * b.scale,
                    transparent: false,
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bounded_and_batched() {
        let mut ps = Particles::new(4);
        for x in [-119., -118., 118., 119.] {
            assert!(ps.emit(Particle {
                pos: Vec3::new(x, -2000., 0.),
                size: 15.,
                ..Default::default()
            }));
        }
        assert!(!ps.emit(Particle::default()));
        ps.build();
        assert_eq!(ps.batches.len(), 3);
        assert_eq!(
            ps.batches
                .iter()
                .map(|b| b.mesh.indices.len())
                .sum::<usize>(),
            4 * 36
        );
        ps.update(1.);
        ps.build();
        assert!(ps.is_empty() && ps.batches.is_empty());
    }
    #[test]
    fn sub_voxel_trail_retains_size_and_position() {
        let mut ps = Particles::new(4);
        for size in [0.25, 1.] {
            assert!(ps.emit(Particle {
                pos: Vec3::splat(2.375),
                size,
                ..Default::default()
            }));
        }
        ps.build();
        assert_eq!(ps.batches.len(), 2);
        let b = &ps.batches[0];
        let x = b
            .mesh
            .vertices
            .iter()
            .map(|v| b.origin.x + b.scale * v.pos[0] as f32);
        let left = x.clone().fold(f32::INFINITY, f32::min);
        let right = x.fold(f32::NEG_INFINITY, f32::max);
        assert_eq!((left, right), (2.25, 2.5));
    }
    #[test]
    fn drag_term_and_gravity() {
        let mut ps = Particles::new(2);
        ps.emit(Particle {
            vel: Vec3::X * 4.,
            drag: 1.,
            gravity: 20.,
            ..Default::default()
        });
        ps.update(0.5);
        assert_eq!(ps.live[0].state.pos, Vec3::X * 2.);
        assert_eq!(ps.live[0].state.vel, Vec3::new(2., -1.5, 0.));
    }
}
