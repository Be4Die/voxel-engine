//! GLES 2.0 fallback for browsers without WebGPU or WebGL 2.
//! Uses the same packed geometry, draw ordering, HUD and material atlas as wgpu.
use crate::{
    mesh::Mesh,
    render::{Camera, Draw, GpuMesh, MeshBuffers, visible_draws},
    sky::{Assets, SkyFrame},
    ui::{SIDE, Ui},
};
use glam::{Mat4, Vec3};
use std::cell::{Cell, OnceCell};
use wasm_bindgen::JsCast;
use web_sys::{
    HtmlCanvasElement, WebGlBuffer, WebGlProgram, WebGlRenderingContext as Gl, WebGlShader,
    WebGlTexture, WebGlUniformLocation as Location,
};

pub(crate) struct Buffers {
    gl: Gl,
    vertices: WebGlBuffer,
    indices: Option<WebGlBuffer>,
    kind: u32,
    count: i32,
}
impl Drop for Buffers {
    fn drop(&mut self) {
        self.gl.delete_buffer(Some(&self.vertices));
        self.gl.delete_buffer(self.indices.as_ref());
    }
}
impl Buffers {
    fn draw(&self, wire: bool) {
        let mode = if wire { Gl::LINES } else { Gl::TRIANGLES };
        let gl = &self.gl;
        gl.bind_buffer(Gl::ARRAY_BUFFER, Some(&self.vertices));
        gl.vertex_attrib_pointer_with_i32(0, 4, Gl::UNSIGNED_BYTE, false, 8, 0);
        gl.vertex_attrib_pointer_with_i32(1, 4, Gl::UNSIGNED_BYTE, false, 8, 4);
        if self.indices.is_some() {
            gl.bind_buffer(Gl::ELEMENT_ARRAY_BUFFER, self.indices.as_ref());
            gl.draw_elements_with_i32(mode, self.count, self.kind, 0);
        } else {
            gl.draw_arrays(mode, 0, self.count);
        }
    }
}

fn shader(gl: &Gl, kind: u32, source: &str) -> Result<WebGlShader, String> {
    let s = gl
        .create_shader(kind)
        .ok_or("WebGL shader allocation failed")?;
    gl.shader_source(&s, source);
    gl.compile_shader(&s);
    if gl.get_shader_parameter(&s, Gl::COMPILE_STATUS).as_bool() == Some(true) {
        return Ok(s);
    }
    let log = gl.get_shader_info_log(&s).unwrap_or_default();
    gl.delete_shader(Some(&s));
    Err(format!("WebGL shader compilation failed: {log}"))
}
fn program(gl: &Gl, vs: &str, fs: &str) -> Result<WebGlProgram, String> {
    let p = gl
        .create_program()
        .ok_or("WebGL program allocation failed")?;
    for (kind, source) in [(Gl::VERTEX_SHADER, vs), (Gl::FRAGMENT_SHADER, fs)] {
        let s = shader(gl, kind, source)?;
        gl.attach_shader(&p, &s);
        gl.delete_shader(Some(&s));
    }
    gl.bind_attrib_location(&p, 0, "a");
    gl.bind_attrib_location(&p, 1, "b");
    gl.bind_attrib_location(&p, 2, "region");
    gl.bind_attrib_location(&p, 3, "coord");
    gl.link_program(&p);
    if gl.get_program_parameter(&p, Gl::LINK_STATUS).as_bool() == Some(true) {
        return Ok(p);
    }
    let log = gl.get_program_info_log(&p).unwrap_or_default();
    gl.delete_program(Some(&p));
    Err(format!("WebGL program link failed: {log}"))
}
fn texture(gl: &Gl, side: i32, data: Option<&[u8]>) -> Result<WebGlTexture, String> {
    let t = gl
        .create_texture()
        .ok_or("WebGL texture allocation failed")?;
    gl.bind_texture(Gl::TEXTURE_2D, Some(&t));
    for name in [Gl::TEXTURE_MIN_FILTER, Gl::TEXTURE_MAG_FILTER] {
        gl.tex_parameteri(Gl::TEXTURE_2D, name, Gl::NEAREST as i32);
    }
    for name in [Gl::TEXTURE_WRAP_S, Gl::TEXTURE_WRAP_T] {
        gl.tex_parameteri(Gl::TEXTURE_2D, name, Gl::CLAMP_TO_EDGE as i32);
    }
    gl.tex_image_2d_with_i32_and_i32_and_i32_and_format_and_type_and_opt_u8_array(
        Gl::TEXTURE_2D,
        0,
        Gl::RGBA as i32,
        side,
        side,
        0,
        Gl::RGBA,
        Gl::UNSIGNED_BYTE,
        data,
    )
    .map_err(|_| "WebGL atlas upload failed")?;
    Ok(t)
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct UiVertex {
    pos: [f32; 2],
    uv: [u16; 2],
    region: [i16; 4],
    tint: [u8; 4],
}
struct Overlay {
    program: WebGlProgram,
    texture: WebGlTexture,
    buffer: WebGlBuffer,
    vertices: Vec<UiVertex>,
}
impl Overlay {
    fn paint(&mut self, gl: &Gl, ui: &mut Ui) -> Result<(), String> {
        gl.use_program(Some(&self.program));
        gl.bind_texture(Gl::TEXTURE_2D, Some(&self.texture));
        for ([x, y, w, h], pixels) in ui.uploads() {
            gl.tex_sub_image_2d_with_i32_and_i32_and_u32_and_type_and_opt_u8_array(
                Gl::TEXTURE_2D,
                0,
                x as i32,
                y as i32,
                w as i32,
                h as i32,
                Gl::RGBA,
                Gl::UNSIGNED_BYTE,
                Some(&pixels),
            )
            .map_err(|_| "WebGL HUD upload failed")?;
        }
        let vertices = &mut self.vertices;
        vertices.clear();
        for ([x, y, w, h], [u, v, du, dv], tint) in ui.sprites() {
            let q = |a: f32, b: f32| UiVertex {
                pos: [x + a * w, y + b * h],
                uv: [(u + a * du.abs()) as u16, (v + b * dv) as u16],
                region: [u, v, du, dv].map(|x| x as i16),
                tint,
            };
            vertices.extend([
                q(0., 0.),
                q(1., 0.),
                q(0., 1.),
                q(0., 1.),
                q(1., 0.),
                q(1., 1.),
            ]);
        }
        if vertices.is_empty() {
            return Ok(());
        }
        gl.disable(Gl::DEPTH_TEST);
        gl.bind_buffer(Gl::ARRAY_BUFFER, Some(&self.buffer));
        gl.buffer_data_with_u8_array(
            Gl::ARRAY_BUFFER,
            bytemuck::cast_slice(vertices),
            Gl::STREAM_DRAW,
        );
        let stride = size_of::<UiVertex>() as i32;
        gl.vertex_attrib_pointer_with_i32(0, 2, Gl::FLOAT, false, stride, 0);
        gl.vertex_attrib_pointer_with_i32(1, 4, Gl::UNSIGNED_BYTE, true, stride, 20);
        gl.enable_vertex_attrib_array(2);
        gl.vertex_attrib_pointer_with_i32(2, 4, Gl::SHORT, false, stride, 12);
        gl.enable_vertex_attrib_array(3);
        gl.vertex_attrib_pointer_with_i32(3, 2, Gl::UNSIGNED_SHORT, false, stride, 8);
        gl.draw_arrays(Gl::TRIANGLES, 0, vertices.len() as i32);
        gl.disable_vertex_attrib_array(3);
        gl.disable_vertex_attrib_array(2);
        Ok(())
    }
}

pub(crate) struct WebGl1 {
    pub(crate) wireframe: bool,
    canvas: HtmlCanvasElement,
    gl: Gl,
    uint_indices: bool,
    atlas: WebGlTexture,
    scene: WebGlProgram,
    matrix: Location,
    transform: Location,
    sky: Location,
    sun: Location,
    direct: Location,
    lamps: Location,
    tints: Location,
    lamp_range: Location,
    clock: Location,
    eye: Location,
    grass_contact: Location,
    overlay: Overlay,
    visible: Vec<(usize, f32)>,
    frame: Cell<SkyFrame>,
    bodies: OnceCell<Vec<Option<GpuMesh>>>,
}
impl WebGl1 {
    pub fn new(canvas: HtmlCanvasElement, atlas: &[u8]) -> Result<Self, String> {
        let ctx = canvas
            .get_context("webgl")
            .ok()
            .flatten()
            .or_else(|| canvas.get_context("experimental-webgl").ok().flatten())
            .ok_or("No WebGL 1 context")?;
        let gl = ctx.dyn_into::<Gl>().map_err(|_| "Expected WebGL 1")?;
        let uint_indices = gl
            .get_extension("OES_element_index_uint")
            .ok()
            .flatten()
            .is_some();
        let scene = program(
            &gl,
            include_str!("webgl1/scene.vert"),
            include_str!("webgl1/scene.frag"),
        )?;
        let location = |name: &str| {
            gl.get_uniform_location(&scene, name)
                .ok_or_else(|| format!("Missing uniform {name}"))
        };
        let overlay_texture = texture(&gl, SIDE as i32, None)?;
        for name in [Gl::TEXTURE_MIN_FILTER, Gl::TEXTURE_MAG_FILTER] {
            gl.tex_parameteri(Gl::TEXTURE_2D, name, Gl::LINEAR as i32);
        }
        let overlay = Overlay {
            program: program(
                &gl,
                include_str!("webgl1/ui.vert"),
                &format!("#define SIDE {SIDE}.0\n{}", include_str!("webgl1/ui.frag")),
            )?,
            texture: overlay_texture,
            buffer: gl.create_buffer().ok_or("HUD buffer allocation failed")?,
            vertices: vec![],
        };
        gl.enable_vertex_attrib_array(0);
        gl.enable_vertex_attrib_array(1);
        gl.blend_func_separate(
            Gl::SRC_ALPHA,
            Gl::ONE_MINUS_SRC_ALPHA,
            Gl::ONE,
            Gl::ONE_MINUS_SRC_ALPHA,
        );
        Ok(Self {
            wireframe: false,
            matrix: location("vp")?,
            transform: location("model")?,
            sky: location("sky")?,
            sun: location("sun")?,
            direct: location("direct")?,
            lamps: location("lamps[0]")?,
            tints: location("tints[0]")?,
            lamp_range: location("lamp_range")?,
            clock: location("clock")?,
            eye: location("eye")?,
            grass_contact: location("grass_contact")?,
            atlas: texture(&gl, 128, Some(atlas))?,
            scene,
            gl,
            canvas,
            uint_indices,
            overlay,
            visible: vec![],
            frame: Cell::default(),
            bodies: OnceCell::new(),
        })
    }
    pub fn resize(&self, w: u32, h: u32) {
        if self.canvas.width() != w {
            self.canvas.set_width(w);
        }
        if self.canvas.height() != h {
            self.canvas.set_height(h);
        }
    }
    pub fn upload(&self, mesh: &Mesh) -> Option<GpuMesh> {
        if mesh.indices.is_empty() {
            return None;
        }
        let gl = &self.gl;
        let buffer = |target, data: &[u8]| {
            let b = gl.create_buffer()?;
            gl.bind_buffer(target, Some(&b));
            gl.buffer_data_with_u8_array(target, data, Gl::STATIC_DRAW);
            Some(b)
        };
        let count = i32::try_from(mesh.indices.len()).ok()?;
        let (vertices, indices, kind, bytes) = if !self.uint_indices && mesh.vertices.len() > 65536
        {
            // WebGL 1 only guarantees 16-bit indices. Expand oversized meshes
            // once on upload when the browser lacks OES_element_index_uint.
            let expanded: Vec<_> = mesh
                .indices
                .iter()
                .map(|&i| mesh.vertices[i as usize])
                .collect();
            (
                buffer(Gl::ARRAY_BUFFER, bytemuck::cast_slice(&expanded))?,
                None,
                0,
                expanded.len() * 8,
            )
        } else {
            let (idx, kind, stride) = if mesh.vertices.len() <= 65536 {
                let small: Vec<u16> = mesh.indices.iter().map(|&i| i as u16).collect();
                (
                    buffer(Gl::ELEMENT_ARRAY_BUFFER, bytemuck::cast_slice(&small))?,
                    Gl::UNSIGNED_SHORT,
                    2,
                )
            } else {
                (
                    buffer(
                        Gl::ELEMENT_ARRAY_BUFFER,
                        bytemuck::cast_slice(&mesh.indices),
                    )?,
                    Gl::UNSIGNED_INT,
                    4,
                )
            };
            (
                buffer(Gl::ARRAY_BUFFER, bytemuck::cast_slice(&mesh.vertices))?,
                Some(idx),
                kind,
                mesh.vertices.len() * 8 + mesh.indices.len() * stride,
            )
        };
        Some(GpuMesh {
            lines: false,
            shared: false,
            bytes: bytes as u64,
            buffers: MeshBuffers::Gl(Buffers {
                gl: gl.clone(),
                vertices,
                indices,
                kind,
                count,
            }),
        })
    }
    pub fn set_sky(&self, frame: SkyFrame, assets: impl FnOnce() -> Assets) {
        self.frame.set(frame);
        self.bodies
            .get_or_init(|| assets().bodies.iter().map(|m| self.upload(m)).collect());
    }
    pub fn present(
        &mut self,
        camera: &Camera,
        draws: &[Draw],
        ui: Option<&mut Ui>,
    ) -> Result<(), String> {
        let gl = &self.gl;
        if gl.is_context_lost() {
            return Err("WebGL 1 context lost. Reload to reconnect.".into());
        }
        let (width, height) = (gl.drawing_buffer_width(), gl.drawing_buffer_height());
        if width <= 0 || height <= 0 {
            return Ok(());
        }
        let aspect = width as f32 / height as f32;
        let vp = camera.matrix(aspect);
        visible_draws(vp, camera, draws, &mut self.visible, |_, _| {});
        let frame = self.frame.get();
        let l = frame.lighting;
        let [r, g, b] = camera.sky.map(|c| {
            if c <= 0.0031308 {
                c * 12.92
            } else {
                1.055 * c.powf(1. / 2.4) - 0.055
            }
        });
        gl.viewport(0, 0, width, height);
        gl.enable(Gl::DEPTH_TEST);
        gl.enable(Gl::CULL_FACE);
        gl.disable(Gl::BLEND);
        gl.depth_mask(true);
        gl.clear_color(r, g, b, 1.);
        gl.clear(Gl::COLOR_BUFFER_BIT | Gl::DEPTH_BUFFER_BIT);
        gl.use_program(Some(&self.scene));
        gl.bind_texture(Gl::TEXTURE_2D, Some(&self.atlas));
        gl.uniform4f(Some(&self.sky), r, g, b, f32::from(l.submerged));
        gl.uniform3fv_with_f32_array(Some(&self.eye), &camera.eye.to_array());
        gl.uniform4fv_with_f32_array(Some(&self.grass_contact), &camera.grass_uniform());
        gl.uniform3fv_with_f32_array(Some(&self.sun), &camera.sun.to_array());
        gl.uniform3fv_with_f32_array(Some(&self.direct), &(l.direct * l.intensity).to_array());
        // Six lamps leave room for the atlas, sky and range on WebGL 1
        // devices with only 16 fragment uniform vectors. Work relative to
        // the eye to preserve precision far from the world origin.
        let mut lamps = [[0.; 4]; 6];
        let mut tints = [[0.; 4]; 6];
        let mut range = 0_f32;
        for (i, p) in l.active_points().take(6).enumerate() {
            let v = p.position - camera.eye;
            lamps[i] = (v.extend(p.radius) / 64.).to_array();
            tints[i] = p.color.extend(p.intensity).to_array();
            range = range.max(v.length() + p.radius);
        }
        gl.uniform4fv_with_f32_array(Some(&self.lamps), lamps.as_flattened());
        gl.uniform4fv_with_f32_array(Some(&self.tints), tints.as_flattened());
        gl.uniform1f(Some(&self.lamp_range), range);
        let matrix = |loc: &Location, m: Mat4| {
            gl.uniform_matrix4fv_with_f32_array(Some(loc), false, &m.to_cols_array())
        };
        if !l.submerged
            && let Some(models) = self.bodies.get()
        {
            let sky_vp =
                glam::camera::rh::proj::directx::perspective(camera.fov, aspect, 1., 4096.)
                    * glam::camera::rh::view::look_to_mat4(Vec3::ZERO, camera.forward, camera.up());
            matrix(&self.matrix, sky_vp);
            gl.uniform3f(Some(&self.clock), 0., 0., 1.);
            for (model, transform) in models.iter().zip(frame.transforms) {
                if let (Some(m), Some(t)) = (model, transform)
                    && let MeshBuffers::Gl(buffer) = &m.buffers
                {
                    matrix(&self.transform, t);
                    buffer.draw(false);
                }
            }
            gl.clear(Gl::DEPTH_BUFFER_BIT);
        }
        matrix(&self.matrix, vp);
        gl.uniform3f(Some(&self.clock), camera.time, camera.far, 0.);
        let mut transparent = false;
        let mut lines = false;
        for &(i, _) in &self.visible {
            let d = draws[i];
            if d.transparent && !transparent {
                gl.enable(Gl::BLEND);
                gl.disable(Gl::CULL_FACE);
                gl.depth_mask(false);
                transparent = true;
            }
            let MeshBuffers::Gl(buffer) = &d.mesh.buffers else {
                continue;
            };
            let mut transform = Mat4::from_mat3(d.basis);
            transform.w_axis = d.origin.extend(1.);
            matrix(&self.transform, transform);
            if d.mesh.lines != lines {
                lines = d.mesh.lines;
                gl.uniform3f(Some(&self.clock), camera.time, camera.far, f32::from(lines));
            }
            buffer.draw(lines || self.wireframe);
        }
        if let Some(ui) = ui {
            gl.enable(Gl::BLEND);
            gl.disable(Gl::CULL_FACE);
            gl.depth_mask(false);
            self.overlay.paint(gl, ui)?;
        }
        Ok(())
    }
}
impl Drop for WebGl1 {
    fn drop(&mut self) {
        self.gl.delete_program(Some(&self.scene));
        self.gl.delete_texture(Some(&self.atlas));
        self.gl.delete_program(Some(&self.overlay.program));
        self.gl.delete_texture(Some(&self.overlay.texture));
        self.gl.delete_buffer(Some(&self.overlay.buffer));
    }
}
