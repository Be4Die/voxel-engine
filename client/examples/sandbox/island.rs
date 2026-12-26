use engine_client::mesh::{Face, Mesh, Mesher, NORMALS};
use engine_core::{
    chunk::Chunk,
    model::Model,
    ray::{self, Hit},
};
use glam::Vec3;

pub type Cell = [i32; 3];
const SIDE: usize = 16;
const ACROSS: usize = 5;
pub const COUNT: usize = ACROSS * ACROSS;
const WIDTH: usize = SIDE * ACROSS;
const HEIGHT: usize = 48;
const WATER: u8 = 10;
const SEA: usize = 7;
pub const MATERIALS: [&str; 9] = [
    "Slate",
    "Granite",
    "Grass",
    "Pine",
    "Wood",
    "Ivory",
    "Vermilion",
    "Iron",
    "Amber",
];

pub fn atlas() -> Vec<u8> {
    let colors = [
        [0, 0, 0],
        [59, 64, 83],
        [110, 119, 124],
        [129, 173, 68],
        [22, 104, 75],
        [151, 81, 44],
        [249, 231, 184],
        [212, 48, 29],
        [32, 40, 52],
        [255, 182, 32],
        [17, 132, 165],
        [197, 151, 82],
        [34, 139, 92],
        [72, 177, 181],
        [255, 226, 65],
    ];
    let mut image = vec![0; 128 * 128 * 4];
    for (m, rgb) in colors.iter().enumerate() {
        for y in 0..8 {
            for x in 0..8 {
                let at = (y * 128 + 8 * m + x) * 4;
                let variation = ((x * 29 + y * 17 + m * 13 + x * y * 3) % 17) as i32 - 8;
                for k in 0..3 {
                    image[at + k] = (rgb[k] + variation).clamp(0, 255) as u8;
                }
                image[at + 3] = if m == WATER as usize { 180 } else { 255 };
            }
        }
    }
    image
}

pub struct Island {
    columns: [Chunk<SIDE, 3>; COUNT],
    dirty: u32,
    undo: Vec<(Cell, u8)>,
}
pub fn origin(i: usize) -> Cell {
    [(i % ACROSS * SIDE) as i32, 0, (i / ACROSS * SIDE) as i32]
}
fn address([x, y, z]: Cell) -> Option<(usize, [usize; 3])> {
    let [x, y, z] = [x, y, z].map(|n| n as usize);
    if x >= WIDTH || y >= HEIGHT || z >= WIDTH {
        return None;
    }
    Some((x / SIDE + ACROSS * (z / SIDE), [x % SIDE, y, z % SIDE]))
}
impl Island {
    pub fn new() -> Self {
        let mut world = Self {
            columns: std::array::from_fn(|_| Chunk::default()),
            dirty: (1 << COUNT) - 1,
            undo: Vec::new(),
        };
        for z in 0..WIDTH as i32 {
            for x in 0..WIDTH as i32 {
                let (dx, dz) = ((x - 40) as f32, (z - 39) as f32);
                let d = (dx * dx + dz * dz * 1.35).sqrt();
                let ridge = (dx * 0.52).cos() + (dz * 0.72).sin() + ((dx + dz) * 0.45).cos();
                let top = ((26. - d * 0.77 + ridge).clamp(2., 15.)) as i32;
                for y in 0..=top.max(SEA as i32) {
                    let m = if y > top {
                        WATER
                    } else if y == top && y >= 11 {
                        if (x * 29 + z * 13 + x * z * 37) % 23 < 2 {
                            12
                        } else {
                            3
                        }
                    } else if (y + x / 3 + z / 3) % 7 < 3 {
                        1
                    } else {
                        2
                    };
                    world.set([x, y, z], m);
                }
            }
        }
        // The VOXB frame is borrowed, then stamped into editable terrain.
        let model = Model::parse(include_bytes!("beacon.voxb")).expect("embedded beacon");
        let [w, h, _] = model.size.map(i32::from);
        let frame = model.clips[0].frames().next().unwrap();
        for (i, &m) in frame.iter().enumerate() {
            let i = i as i32;
            if m != 0 {
                world.set([i % w + 34, (i / w) % h + 16, i / (w * h) + 31], m);
            }
        }
        for (x, z, h) in [
            (25, 37, 11),
            (27, 43, 9),
            (31, 48, 7),
            (32, 30, 12),
            (37, 27, 9),
            (48, 31, 9),
            (54, 33, 12),
            (55, 40, 8),
            (50, 46, 6),
            (26, 32, 8),
        ] {
            let y = (0..16)
                .rev()
                .find(|&y| world.get([x, y, z]) == 3 || world.get([x, y, z]) == 12)
                .unwrap_or(10)
                + 1;
            for j in 0..h {
                world.set([x, y + j, z], 5);
                if j >= 2 {
                    let r = (h - j + 2) / 4;
                    for a in -r..=r {
                        for b in -r..=r {
                            if a * a + b * b <= r * r + 1 {
                                world.set([x + a, y + j, z + b], if j % 3 == 0 { 12 } else { 4 });
                            }
                        }
                    }
                }
            }
        }
        // Descending steps and pier.
        for z in 42..=69 {
            let y = (16 - (z - 47).max(0) / 2).max(8);
            for x in 38..=42 {
                for clear in y + 1..=16 {
                    world.set([x, clear, z], 0);
                }
                world.set(
                    [x, y, z],
                    if z >= 56 {
                        if z % 3 == 0 { 5 } else { 11 }
                    } else {
                        6
                    },
                );
            }
            if z >= 55 && z % 4 == 0 {
                for x in [37, 43] {
                    for j in 2..=y + 1 {
                        world.set([x, j, z], 5);
                    }
                }
            }
        }
        // A small sailboat moored east of the pier.
        for along in -6i32..=6 {
            let beam = (7 - along.abs()).min(3);
            for across in -beam..=beam {
                let x = 64 + along;
                let z = 55 + across;
                world.set([x, 8, z], 5);
                world.set(
                    [x, 9, z],
                    if across.abs() == beam || along.abs() == 6 {
                        7
                    } else {
                        11
                    },
                );
            }
        }
        for y in 10..=25 {
            world.set([64, y, 55], 8);
            for i in 1..=(24 - y) / 2 {
                world.set([64 + i, y, 55], if y == 15 || y == 16 { 7 } else { 6 });
            }
            for i in 1..=(22 - y) / 2 {
                world.set([64 - i, y, 55], 6);
            }
        }
        for i in 1..=4 {
            world.set([64 + i, 25, 55], 7);
        }
        for column in &mut world.columns {
            column.compact();
        }
        world
    }
    pub fn get(&self, p: Cell) -> u8 {
        address(p).map_or(0, |(i, [x, y, z])| self.columns[i].get(x, y, z))
    }
    fn set(&mut self, p: Cell, material: u8) -> bool {
        let Some((i, [x, y, z])) = address(p) else {
            return false;
        };
        if !self.columns[i].set(x, y, z, material) {
            return false;
        }
        self.dirty |= 1 << i;
        for d in [0, 1, 4, 5] {
            if let Some((j, _)) = address(std::array::from_fn(|a| p[a] + NORMALS[d][a])) {
                self.dirty |= 1 << j;
            }
        }
        true
    }
    pub fn edit(&mut self, hit: Hit<u8>, material: u8) -> bool {
        let p = if material == 0 {
            hit.cell
        } else if let Some(p) = hit.previous {
            p
        } else {
            return false;
        };
        let old = self.get(p);
        if !self.set(p, material) {
            return false;
        }
        if self.undo.len() >= 1024 {
            self.undo.drain(..512);
        }
        self.undo.push((p, old));
        true
    }
    pub fn undo(&mut self) {
        if let Some((p, m)) = self.undo.pop() {
            self.set(p, m);
        }
    }
    pub fn cast(&self, eye: Vec3, dir: Vec3) -> Option<Hit<u8>> {
        ray::trace(eye.to_array(), dir.to_array(), 300., |p| {
            let m = self.get(p);
            (m != 0).then_some(m)
        })
    }
    pub fn invalidate(&mut self) {
        self.dirty = (1 << COUNT) - 1;
    }
    pub fn take_dirty(&mut self) -> u32 {
        std::mem::take(&mut self.dirty)
    }
    pub fn mesh(&self, i: usize, worker: &mut Mesher, out: &mut Mesh, water: bool) {
        out.clear();
        let base = origin(i);
        worker.greedy(
            [SIDE as u8, HEIGHT as u8, SIDE as u8],
            [0; 3],
            1,
            out,
            |p, d| {
                let p = std::array::from_fn(|a| p[a] + base[a]);
                let m = self.get(p);
                if m == 0 || water != (m == WATER) {
                    return Face::default();
                }
                let neighbor = self.get(std::array::from_fn(|a| p[a] + NORMALS[d][a]));
                if neighbor == 0 || (!water && neighbor == WATER) {
                    Face::lit(m)
                } else {
                    Face::default()
                }
            },
        );
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn beacon_and_seams() {
        let mut world = Island::new();
        let hit = world.cast(Vec3::new(40.5, 47., 37.5), Vec3::NEG_Y).unwrap();
        assert_eq!(hit.cell, [40, 44, 37]);
        assert!(world.edit(hit, 7));
        assert_eq!(world.get([40, 45, 37]), 7);
        world.undo();
        assert_eq!(world.get([40, 45, 37]), 0);
        world.take_dirty();
        assert!(world.set([15, 40, 20], 3));
        assert_eq!(world.take_dirty(), (1 << 5) | (1 << 6));
        assert!(!world.set([-1, 0, 0], 4));
    }
}
