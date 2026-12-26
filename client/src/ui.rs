//! Immediate-mode 2D batch. Tinted rectangles, text and sprites share an atlas
//! and are composited in submission order by a single instanced draw.
use ab_glyph::{Font, FontRef, ScaleFont, point};
use engine_core::binary::invalid;
use std::{collections::HashMap, io};
use wgpu::*;

pub(crate) const SIDE: u32 = 1024;
pub type Tint = [u8; 4];
/// Left, top, width, height in logical units.
pub type Rect = [f32; 4];

#[derive(Clone, Copy, Debug)]
pub struct Image {
    x: u32,
    y: u32,
    w: u32,
    h: u32,
}
impl Image {
    pub fn size(self) -> [u32; 2] {
        [self.w, self.h]
    }
    pub fn region(self, [x, y, w, h]: [u32; 4]) -> Option<Self> {
        (x.checked_add(w)? <= self.w && y.checked_add(h)? <= self.h).then_some(Self {
            x: self.x + x,
            y: self.y + y,
            w,
            h,
        })
    }
}
#[derive(Clone, Copy)]
struct Glyph {
    image: Option<Image>,
    offset: [f32; 2],
    advance: f32,
}
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
#[repr(C)]
struct Quad {
    rect: Rect,
    uv: Rect,
    tint: Tint,
}
#[derive(Default)]
struct Shelf {
    x: u32,
    y: u32,
    row: u32,
}
impl Shelf {
    fn insert(&mut self, w: u32, h: u32) -> io::Result<Image> {
        if w == 0 || h == 0 || w > SIDE || h > SIDE {
            return Err(invalid("invalid UI image size"));
        }
        if self.x + w > SIDE {
            self.y += self.row;
            self.x = 0;
            self.row = 0;
        }
        if self.y + h > SIDE {
            return Err(invalid("UI atlas full"));
        }
        let image = Image {
            x: self.x,
            y: self.y,
            w,
            h,
        };
        self.x += w;
        self.row = self.row.max(h);
        Ok(image)
    }
}
struct UiGpu {
    pipeline: RenderPipeline,
    bindings: BindGroup,
    atlas: Texture,
    buffer: Buffer,
}
pub struct Ui {
    gpu: Option<UiGpu>,
    shelf: Shelf,
    uploads: Vec<(Image, Vec<u8>)>,
    quads: Vec<Quad>,
    font: FontRef<'static>,
    glyphs: HashMap<char, Glyph>,
    scale: [f32; 2],
}
fn instances(device: &Device, count: usize) -> Buffer {
    device.create_buffer(&BufferDescriptor {
        label: Some("UI quads"),
        size: (count * size_of::<Quad>()) as u64,
        usage: BufferUsages::VERTEX | BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

impl Ui {
    pub fn new(device: &Device, format: TextureFormat, font: &'static [u8]) -> io::Result<Self> {
        let font = FontRef::try_from_slice(font).map_err(|_| invalid("invalid UI font"))?;
        let atlas = device.create_texture(&TextureDescriptor {
            label: Some("UI atlas"),
            size: Extent3d {
                width: SIDE,
                height: SIDE,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: TextureFormat::Rgba8Unorm,
            usage: TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let shader = device.create_shader_module(include_wgsl!("ui.wgsl"));
        let pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("UI"),
            layout: None,
            vertex: VertexState {
                module: &shader,
                entry_point: Some("vertex"),
                compilation_options: Default::default(),
                buffers: &[VertexBufferLayout {
                    array_stride: size_of::<Quad>() as u64,
                    step_mode: VertexStepMode::Instance,
                    attributes: &vertex_attr_array![0=>Float32x4,1=>Float32x4,2=>Unorm8x4],
                }],
            },
            fragment: Some(FragmentState {
                module: &shader,
                entry_point: Some(if format.is_srgb() { "linear" } else { "srgb" }),
                compilation_options: Default::default(),
                targets: &[Some(ColorTargetState {
                    format,
                    blend: Some(BlendState::ALPHA_BLENDING),
                    write_mask: ColorWrites::ALL,
                })],
            }),
            primitive: PrimitiveState {
                topology: PrimitiveTopology::TriangleStrip,
                ..Default::default()
            },
            depth_stencil: None,
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });
        let bindings = device.create_bind_group(&BindGroupDescriptor {
            label: Some("UI"),
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[BindGroupEntry {
                binding: 0,
                resource: BindingResource::TextureView(&atlas.create_view(&Default::default())),
            }],
        });
        Self::init(
            font,
            Some(UiGpu {
                pipeline,
                bindings,
                atlas,
                buffer: instances(device, 1024),
            }),
        )
    }
    #[cfg(target_arch = "wasm32")]
    pub(crate) fn legacy(font: &'static [u8]) -> io::Result<Self> {
        Self::init(
            FontRef::try_from_slice(font).map_err(|_| invalid("invalid UI font"))?,
            None,
        )
    }
    #[cfg(target_arch = "wasm32")]
    pub(crate) fn uploads(&mut self) -> impl Iterator<Item = ([u32; 4], Vec<u8>)> + '_ {
        self.uploads
            .drain(..)
            .map(|(i, data)| ([i.x, i.y, i.w, i.h], data))
    }
    #[cfg(target_arch = "wasm32")]
    pub(crate) fn sprites(&self) -> impl Iterator<Item = (Rect, Rect, Tint)> + '_ {
        self.quads.iter().map(|q| (q.rect, q.uv, q.tint))
    }
    fn init(font: FontRef<'static>, gpu: Option<UiGpu>) -> io::Result<Self> {
        let mut ui = Self {
            gpu,
            shelf: Shelf::default(),
            uploads: vec![],
            quads: Vec::with_capacity(1024),
            font,
            glyphs: HashMap::new(),
            scale: [1.; 2],
        };
        ui.image([1, 1], vec![255; 4])?;
        Ok(ui)
    }

    pub fn image(&mut self, [w, h]: [u32; 2], rgba: Vec<u8>) -> io::Result<Image> {
        if w > SIDE || h > SIDE || rgba.len() != (w * h * 4) as usize {
            return Err(invalid("invalid UI pixels"));
        }
        let img = self.shelf.insert(w, h)?;
        self.uploads.push((img, rgba));
        Ok(img)
    }
    pub fn update(&mut self, img: Image, rgba: Vec<u8>) -> io::Result<()> {
        if rgba.len() != (img.w * img.h * 4) as usize {
            return Err(invalid("invalid UI pixel count"));
        }
        self.uploads.push((img, rgba));
        Ok(())
    }
    /// Logical canvas scaled to the target. Coordinates start at the top left.
    pub fn begin(&mut self, [w, h]: [f32; 2]) {
        self.quads.clear();
        self.scale = [2. / w.max(1.), -2. / h.max(1.)];
    }
    pub fn sprite(&mut self, img: Image, [x, y, w, h]: Rect, tint: Tint) {
        let [sx, sy] = self.scale;
        self.quads.push(Quad {
            rect: [x * sx - 1., 1. + y * sy, w * sx, h * sy],
            uv: [img.x as f32, img.y as f32, img.w as f32, img.h as f32],
            tint,
        });
    }
    pub fn rect(&mut self, bounds: Rect, tint: Tint) {
        self.sprite(
            Image {
                x: 0,
                y: 0,
                w: 1,
                h: 1,
            },
            bounds,
            tint,
        )
    }
    pub fn border(&mut self, [x, y, w, h]: Rect, width: f32, tint: Tint) {
        for r in [
            [x, y, w, width],
            [x, y + h - width, w, width],
            [x, y + width, width, h - 2. * width],
            [x + w - width, y + width, width, h - 2. * width],
        ] {
            self.rect(r, tint);
        }
    }
    fn glyph(&mut self, ch: char) -> Glyph {
        if let Some(g) = self.glyphs.get(&ch) {
            return *g;
        }
        let font = self.font.as_scaled(16.);
        let id = font.glyph_id(ch);
        let mut meta = Glyph {
            image: None,
            offset: [0.; 2],
            advance: font.h_advance(id).round(),
        };
        if let Some(g) =
            font.outline_glyph(id.with_scale_and_position(16., point(0., font.ascent().round())))
        {
            let bounds = g.px_bounds();
            let [w, h] = [bounds.width() as u32, bounds.height() as u32];
            if w <= SIDE && h <= SIDE {
                let mut rgba = vec![255; (w * h * 4) as usize];
                g.draw(|x, y, a| rgba[((x + y * w) * 4 + 3) as usize] = (a * 255.).round() as u8);
                meta.offset = [bounds.min.x, bounds.min.y];
                meta.image = self.image([w, h], rgba).ok();
                if meta.image.is_none() && ch != '?' {
                    return self.glyph('?');
                }
            }
        }
        self.glyphs.insert(ch, meta);
        meta
    }
    pub fn width(&mut self, text: &str, size: f32) -> f32 {
        text.chars().map(|ch| self.glyph(ch).advance).sum::<f32>() * size / 16.
    }
    pub fn text(&mut self, pos: [f32; 2], text: &str, size: f32, tint: Tint) {
        self.label(pos, text, size, tint, f32::INFINITY);
    }
    pub fn label(&mut self, [x, y]: [f32; 2], text: &str, size: f32, tint: Tint, max_width: f32) {
        let scale = size / 16.;
        let mut pen = x;
        for ch in text.chars() {
            let g = self.glyph(ch);
            let next = pen + g.advance * scale;
            if next > x + max_width {
                break;
            }
            if let Some(img) = g.image {
                self.sprite(
                    img,
                    [
                        (pen + g.offset[0] * scale).round(),
                        (y + g.offset[1] * scale).round(),
                        img.w as f32 * scale,
                        img.h as f32 * scale,
                    ],
                    tint,
                );
            }
            pen = next;
        }
    }
    pub fn paint(
        &mut self,
        device: &Device,
        queue: &Queue,
        encoder: &mut CommandEncoder,
        view: &TextureView,
        size: [u32; 2],
    ) {
        if self.quads.is_empty() || size.contains(&0) {
            return;
        }
        let Some(gpu) = &mut self.gpu else { return };
        for (i, pixels) in self.uploads.drain(..) {
            queue.write_texture(
                TexelCopyTextureInfo {
                    origin: Origin3d {
                        x: i.x,
                        y: i.y,
                        z: 0,
                    },
                    ..gpu.atlas.as_image_copy()
                },
                &pixels,
                TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(i.w * 4),
                    rows_per_image: None,
                },
                Extent3d {
                    width: i.w,
                    height: i.h,
                    depth_or_array_layers: 1,
                },
            );
        }
        let bytes = bytemuck::cast_slice(&self.quads);
        if bytes.len() as u64 > gpu.buffer.size() {
            gpu.buffer = instances(device, self.quads.len().next_power_of_two());
        }
        queue.write_buffer(&gpu.buffer, 0, bytes);
        let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
            label: Some("UI"),
            color_attachments: &[Some(RenderPassColorAttachment {
                view,
                resolve_target: None,
                depth_slice: None,
                ops: Operations {
                    load: LoadOp::Load,
                    store: StoreOp::Store,
                },
            })],
            ..Default::default()
        });
        pass.set_pipeline(&gpu.pipeline);
        pass.set_bind_group(0, &gpu.bindings, &[]);
        pass.set_vertex_buffer(0, gpu.buffer.slice(..));
        pass.draw(0..4, 0..self.quads.len() as u32);
    }
}
