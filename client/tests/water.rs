#![cfg(not(target_arch = "wasm32"))]

use engine_client::{
    mesh::{Face, Mesh},
    render::{Backends, Camera, Capture, Draw},
};
use glam::{Mat3, Vec3};

#[test]
#[ignore = "requires an offscreen GPU adapter"]
fn far_water_wall_cannot_tint_adjacent_surface_tiles() {
    let atlas = [17, 132, 165, 180].repeat(128 * 128);
    let mut gpu = pollster::block_on(Capture::new(Backends::all(), 128, 128, &atlas)).unwrap();
    let camera = Camera {
        eye: Vec3::new(8., 10., 20.),
        forward: Vec3::new(0., -6., -16.).normalize(),
        grass_contact: None,
        fov: 1.2,
        far: 100.,
        time: 0.,
        sky: [0.29, 0.57, 0.71],
        sun: Vec3::Y,
        roll: 0.,
    };
    let tile = |faces: &[usize]| {
        let mut mesh = Mesh::default();
        for &face in faces {
            let (origin, extent) = match face {
                3 => ([0, 4, 0], [8, 8]), // surface
                4 => ([0, 0, 0], [8, 4]), // far wall
                5 => ([0, 0, 8], [8, 4]), // near wall
                _ => unreachable!(),
            };
            mesh.quad(origin, extent, face, Face::lit(1));
        }
        gpu.renderer.upload(&mesh).unwrap()
    };
    let top = tile(&[3]);
    let left = tile(&[4, 3]);
    let right = tile(&[3, 4]);
    let front = tile(&[3, 5]);
    let draw = |mesh, x| Draw {
        mesh,
        origin: Vec3::X * x,
        basis: Mat3::IDENTITY,
        center: Vec3::new(x + 4., 2., 4.),
        radius: 6.,
        transparent: true,
    };
    // Two adjacent tiles submit the same back wall in opposite primitive orders.
    let reference = gpu
        .rgba(&camera, &[draw(&top, 0.), draw(&top, 8.)])
        .unwrap();
    let tiled = gpu
        .rgba(&camera, &[draw(&left, 0.), draw(&right, 8.)])
        .unwrap();
    assert!(tiled == reference, "back wall leaked through the water");
    let facing = gpu
        .rgba(&camera, &[draw(&front, 0.), draw(&top, 8.)])
        .unwrap();
    assert!(facing != reference, "front-facing water wall disappeared");
}
