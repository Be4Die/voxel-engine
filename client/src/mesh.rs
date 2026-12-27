use bytemuck::{Pod, Zeroable};
use engine_core::model::Model;

#[derive(Clone, Copy, Debug, Pod, Zeroable, PartialEq, Eq)]
#[repr(C)]
pub struct Vertex {
    pub pos: [u8; 3],
    pub normal_ao: u8,
    pub uv: [u8; 2],
    pub material: u8,
    pub light: u8,
}
const _: () = assert!(size_of::<Vertex>() == 8);
/// OR into normal_ao on static quads in the transparent pass. Glass
/// uses the atlas colour, with denser edges at eight-texel intervals.
/// Bit 6 with bit 5 remains the older tall-grass encoding.
pub const GLASS_SURFACE: u8 = 0x40;
#[derive(Default, Debug, Clone)]
pub struct Mesh {
    pub vertices: Vec<Vertex>,
    pub indices: Vec<u32>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Face {
    pub material: u8,
    pub ao: [u8; 4],
}
impl Face {
    pub fn lit(material: u8) -> Self {
        Self {
            material,
            ao: [3; 4],
        }
    }
}
pub const AXES: [[usize; 3]; 3] = [[0, 2, 1], [1, 0, 2], [2, 0, 1]];
pub const NORMALS: [[i32; 3]; 6] = [
    [-1, 0, 0],
    [1, 0, 0],
    [0, -1, 0],
    [0, 1, 0],
    [0, 0, -1],
    [0, 0, 1],
];
pub fn oriented_uv(d: usize, u: u8, v: u8) -> [u8; 2] {
    match d {
        1 | 4 => [1 - u, v],
        3 => [u, 1 - v],
        _ => [u, v],
    }
}
impl Mesh {
    pub fn clear(&mut self) {
        self.vertices.clear();
        self.indices.clear();
    }
    pub fn quad(&mut self, origin: [u8; 3], extent: [u8; 2], d: usize, f: Face) {
        let [_, u, v] = AXES[d / 2];
        let base = self.vertices.len() as u32;
        let [w, h] = extent;
        for ([a, b], ao) in [[0, 0], [1, 0], [1, 1], [0, 1]].into_iter().zip(f.ao) {
            let mut pos = origin;
            let [du, dv] = oriented_uv(d, a, b);
            pos[u] += du * w;
            pos[v] += dv * h;
            self.vertices.push(Vertex {
                pos,
                normal_ao: d as u8 | (ao << 3),
                uv: [a * w, b * h],
                material: f.material,
                light: 15,
            });
        }
        let [a, b, c, d] = f.ao;
        let indices = if a + c > b + d {
            [1, 2, 3, 1, 3, 0]
        } else {
            [0, 1, 2, 0, 2, 3]
        };
        self.indices.extend(indices.map(|i| i + base));
    }
}
/// One reusable plane of face keys per meshing worker. A zero material is empty.
#[derive(Default)]
pub struct Mesher {
    grid: Vec<Face>,
}
impl Mesher {
    pub fn model_frame(
        &mut self,
        model: &Model<'_>,
        clip: usize,
        frame: usize,
        mesh: &mut Mesh,
    ) -> bool {
        let Some(data) = model.clips.get(clip).and_then(|c| c.frames().nth(frame)) else {
            return false;
        };
        self.voxels(model.size, data, [0; 3], mesh);
        true
    }
    pub fn voxels(&mut self, size: [u8; 3], data: &[u8], origin: [u8; 3], mesh: &mut Mesh) {
        let [sx, sy, sz] = size.map(usize::from);
        assert_eq!(data.len(), sx * sy * sz);
        let sample = |[x, y, z]: [i32; 3]| {
            let [x, y, z] = [x, y, z].map(|v| v as usize);
            if x < sx && y < sy && z < sz {
                data[x + sx * (y + sy * z)]
            } else {
                0
            }
        };
        self.greedy(size, origin, 1, mesh, |p, d| {
            let mat = sample(p);
            if mat != 0 && sample(std::array::from_fn(|i| p[i] + NORMALS[d][i])) == 0 {
                Face::lit(mat)
            } else {
                Face::default()
            }
        });
    }
    /// Append the visible faces. Only rectangles with identical material and
    /// four matching AO values merge, preserving hard lighting discontinuities.
    pub fn greedy(
        &mut self,
        size: [u8; 3],
        origin: [u8; 3],
        step: u8,
        mesh: &mut Mesh,
        mut face: impl FnMut([i32; 3], usize) -> Face,
    ) {
        assert!((0..3).all(|i| size[i] as u16 * step as u16 + origin[i] as u16 <= 255));
        let size = size.map(usize::from);
        for d in 0..6 {
            let [axis, u, v] = AXES[d / 2];
            let (width, height) = (size[u], size[v]);
            self.grid.resize(width * height, Face::default());
            for slice in 0..size[axis] {
                let mut p = [0; 3];
                p[axis] = slice as i32;
                let mut any = false;
                for y in 0..height {
                    p[v] = y as i32;
                    for x in 0..width {
                        p[u] = x as i32;
                        let f = face(p, d);
                        any |= f.material != 0;
                        self.grid[y * width + x] = f;
                    }
                }
                if !any {
                    continue;
                }
                for y in 0..height {
                    let mut x = 0;
                    while x < width {
                        let i = y * width + x;
                        let f = self.grid[i];
                        if f.material == 0 {
                            x += 1;
                            continue;
                        }
                        let mut w = 1;
                        while x + w < width && self.grid[i + w] == f {
                            w += 1;
                        }
                        let mut h = 1;
                        while y + h < height
                            && self.grid[i + h * width..i + h * width + w]
                                .iter()
                                .all(|&a| a == f)
                        {
                            h += 1;
                        }
                        for j in 1..h {
                            self.grid[i + j * width..i + j * width + w].fill(Face::default());
                        }
                        let mut pos = origin;
                        pos[axis] += (slice + d % 2) as u8 * step;
                        pos[u] += x as u8 * step;
                        pos[v] += y as u8 * step;
                        mesh.quad(pos, [w as u8 * step, h as u8 * step], d, f);
                        x += w;
                    }
                }
            }
        }
    }
}
#[test]
fn solid_rectangular_model() {
    let mut m = Mesh::default();
    Mesher::default().voxels([130, 2, 3], &[7; 780], [0; 3], &mut m);
    assert_eq!((m.vertices.len(), m.indices.len()), (24, 36));
    for (d, q) in m.vertices.as_chunks::<4>().0.iter().enumerate() {
        let p = |i: usize| glam::IVec3::from_array(q[i].pos.map(i32::from));
        assert!((p(1) - p(0)).cross(p(2) - p(0)).dot(NORMALS[d].into()) > 0);
    }
}
