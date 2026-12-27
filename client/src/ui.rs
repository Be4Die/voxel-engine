//! Immediate-mode 2D batch. Tinted rectangles, text and sprites share an atlas
//! and are composited in submission order by a single instanced draw.
use ab_glyph::{Font, FontRef, ScaleFont, point};
use engine_core::binary::invalid;
use std::{collections::HashMap, io};
use wgpu::*;

pub(crate) const SIDE: u32 = 2048;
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
const WHITE_TEXEL: Image = Image {
    x: SIDE - 1,
    y: SIDE - 1,
    w: 1,
    h: 1,
};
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
    fn height(&self) -> u32 {
        self.y + self.row
    }

    fn insert(&mut self, w: u32, h: u32, limit: u32) -> io::Result<Image> {
        if w == 0 || h == 0 || w > SIDE || h > SIDE {
            return Err(invalid("invalid UI image size"));
        }
        let y = if self.x + w > SIDE {
            self.height()
        } else {
            self.y
        };
        if y + h > limit {
            return Err(invalid("UI atlas full"));
        }
        if self.x + w > SIDE {
            self.y += self.row;
            self.x = 0;
            self.row = 0;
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
    fade: Image,
    uploads: Vec<(Image, Vec<u8>)>,
    quads: Vec<Quad>,
    font: FontRef<'static>,
    fallback: Option<FontRef<'static>>,
    // Persistent images pack from the top, disposable glyphs from the bottom.
    text_shelf: Shelf,
    reset_text: bool,
    density: f32,
    glyphs: HashMap<(char, u8), Glyph>,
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
    pub const ATLAS_BYTES: u64 = SIDE as u64 * SIDE as u64 * 4;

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
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: BindingResource::TextureView(&atlas.create_view(&Default::default())),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: BindingResource::Sampler(&device.create_sampler(
                        &SamplerDescriptor {
                            min_filter: FilterMode::Linear,
                            mag_filter: FilterMode::Linear,
                            ..Default::default()
                        },
                    )),
                },
            ],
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
            fade: WHITE_TEXEL,
            uploads: vec![],
            quads: Vec::with_capacity(1024),
            font,
            fallback: None,
            text_shelf: Shelf::default(),
            reset_text: false,
            density: 1.,
            glyphs: HashMap::new(),
            scale: [1.; 2],
        };
        // One shared alpha ramp for panel lighting, in the same sprite batch.
        let ramp = (0..64).rev().flat_map(|i| [255, 255, 255, i * 4]).collect();
        ui.fade = ui.image([1, 64], ramp)?;
        ui.update(WHITE_TEXEL, vec![255; 4])?;
        Ok(ui)
    }

    pub fn image(&mut self, [w, h]: [u32; 2], rgba: Vec<u8>) -> io::Result<Image> {
        if w > SIDE || h > SIDE || rgba.len() != (w * h * 4) as usize {
            return Err(invalid("invalid UI pixels"));
        }
        let img = self
            .shelf
            .insert(w, h, SIDE - 1 - self.text_shelf.height())?;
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
        self.begin_scaled([w, h], 1.);
    }

    /// The canvas is logical, but rasterize and position type in physical pixels.
    pub fn begin_scaled(&mut self, [w, h]: [f32; 2], pixels_per_unit: f32) {
        self.quads.clear();
        self.density = pixels_per_unit.max(f32::EPSILON);
        // Never evict on a draw: quads already submitted still need these glyphs.
        if self.reset_text {
            self.glyphs.clear();
            self.text_shelf = Shelf::default();
            self.reset_text = false;
        }
        self.scale = [2. / w.max(1.), -2. / h.max(1.)];
    }
    pub fn sprite(&mut self, img: Image, bounds: Rect, tint: Tint) {
        self.push_sprite(img, bounds, tint, false)
    }
    /// Bilinear sampling confined to this image even for adjacent atlas regions.
    pub fn sprite_linear(&mut self, img: Image, bounds: Rect, tint: Tint) {
        self.push_sprite(img, bounds, tint, true)
    }
    fn push_sprite(&mut self, img: Image, [x, y, w, h]: Rect, tint: Tint, linear: bool) {
        let [sx, sy] = self.scale;
        // A signed width selects filtering without adding a field to every quad.
        let width = if linear {
            -(img.w as f32)
        } else {
            img.w as f32
        };
        self.quads.push(Quad {
            rect: [x * sx - 1., 1. + y * sy, w * sx, h * sy],
            uv: [img.x as f32, img.y as f32, width, img.h as f32],
            tint,
        });
    }
    pub fn rect(&mut self, bounds: Rect, tint: Tint) {
        self.sprite(WHITE_TEXEL, bounds, tint)
    }
    /// Fade from tint at the upper edge to transparent at the lower edge.
    pub fn fade(&mut self, bounds: Rect, tint: Tint) {
        self.sprite_linear(self.fade, bounds, tint)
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
    /// Round the corners without covering translucent pixels twice.
    pub fn rounded_rect(&mut self, r: Rect, radius: f32, tint: Tint) {
        self.rounded(r, radius, None, tint)
    }
    pub fn rounded_border(&mut self, r: Rect, radius: f32, width: f32, tint: Tint) {
        self.rounded(r, radius, Some(width), tint)
    }
    fn rounded(&mut self, [x, y, w, h]: Rect, radius: f32, width: Option<f32>, tint: Tint) {
        if w <= 0. || h <= 0. {
            return;
        }
        let r = radius.min(w.min(h) * 0.5).max(0.).floor();
        let stroke = width.unwrap_or(w.max(h)).min(w * 0.5);
        let inset = |r: f32, dy: f32| r - (r * r - dy * dy).max(0.).sqrt();
        for row in 0..r as u32 {
            let dy = r - row as f32 - 0.5;
            let left = inset(r, dy).round();
            let inner = r - stroke;
            for ty in [y + row as f32, y + h - 1. - row as f32] {
                if width.is_none() || dy >= inner {
                    self.rect([x + left, ty, w - 2. * left, 1.], tint);
                } else {
                    let end = (stroke + inset(inner, dy)).round();
                    self.rect([x + left, ty, end - left, 1.], tint);
                    self.rect([x + w - end, ty, end - left, 1.], tint);
                }
            }
        }
        if h > 2. * r {
            if width.is_none() || 2. * stroke >= h {
                self.rect([x, y + r, w, h - 2. * r], tint);
            } else {
                let cap = stroke.max(r);
                if cap > r {
                    self.rect([x, y + r, w, cap - r], tint);
                    self.rect([x, y + h - cap, w, cap - r], tint);
                }
                for left in [x, x + w - stroke] {
                    self.rect([left, y + cap, stroke, h - 2. * cap], tint);
                }
            }
        }
    }
    pub fn batch_bytes(&self) -> (usize, usize) {
        (
            self.quads.len() * size_of::<Quad>(),
            self.quads.capacity() * size_of::<Quad>(),
        )
    }
    pub fn set_fallback_font(&mut self, bytes: &'static [u8]) -> io::Result<()> {
        self.fallback =
            Some(FontRef::try_from_slice(bytes).map_err(|_| invalid("invalid fallback font"))?);
        self.reset_text = true;
        Ok(())
    }

    fn glyph(&mut self, ch: char, px: u8) -> Glyph {
        if let Some(g) = self.glyphs.get(&(ch, px)) {
            return *g;
        }
        let face = if self.font.glyph_id(ch).0 == 0 {
            self.fallback.as_ref().unwrap_or(&self.font)
        } else {
            &self.font
        };
        // ab_glyph scales the entire line box. Request an em of px pixels,
        // keeping the centre of the ascenders / descenders in the layout box.
        let height = px as f32 * face.height_unscaled()
            / face.units_per_em().unwrap_or(face.height_unscaled());
        let font = face.as_scaled(height);
        let id = font.glyph_id(ch);
        let baseline = (font.ascent() + (px as f32 - height) * 0.5).round();
        let mut meta = Glyph {
            image: None,
            offset: [0.; 2],
            advance: font.h_advance(id),
        };
        if let Some(g) = font.outline_glyph(id.with_scale_and_position(height, point(0., baseline)))
        {
            let bounds = g.px_bounds();
            let [w, h] = [bounds.width() as u32, bounds.height() as u32];
            if w > 0 && h > 0 {
                let Ok(mut img) = self.text_shelf.insert(w, h, SIDE - 1 - self.shelf.height())
                else {
                    self.reset_text = true;
                    return meta;
                };
                img.y = SIDE - 1 - img.y - h;
                let mut rgba = vec![255; (w * h * 4) as usize];
                g.draw(|x, y, a| rgba[((x + y * w) * 4 + 3) as usize] = (a * 255.).round() as u8);
                self.uploads.push((img, rgba));
                meta.offset = [bounds.min.x, bounds.min.y];
                meta.image = Some(img);
            }
        }
        self.glyphs.insert((ch, px), meta);
        meta
    }
    fn text_pixels(&self, size: f32) -> u8 {
        (size * self.density).round().clamp(1., 128.) as u8
    }
    pub fn width(&mut self, text: &str, size: f32) -> f32 {
        let px = self.text_pixels(size);
        text.chars()
            .map(|ch| self.glyph(ch, px).advance)
            .sum::<f32>()
            * (size / px as f32)
    }
    pub fn text(&mut self, pos: [f32; 2], text: &str, size: f32, tint: Tint) {
        self.label(pos, text, size, tint, f32::INFINITY);
    }
    pub fn label(&mut self, [x, y]: [f32; 2], text: &str, size: f32, tint: Tint, max_width: f32) {
        let px = self.text_pixels(size);
        let advance = size / px as f32;
        let unit = self.density.recip();
        let mut pen = 0.;
        for ch in text.chars() {
            let g = self.glyph(ch, px);
            let next = pen + g.advance;
            if next * advance > max_width {
                break;
            }
            if let Some(img) = g.image {
                let origin = ((x + pen * advance) * self.density).round();
                self.sprite(
                    img,
                    [
                        (origin + g.offset[0]) * unit,
                        ((y * self.density).round() + g.offset[1]) * unit,
                        img.w as f32 * unit,
                        img.h as f32 * unit,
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

#[test]
fn shelves_share_space_but_cannot_overwrite_the_other_or_the_white_texel() {
    let (mut top, mut bottom) = (Shelf::default(), Shelf::default());
    let limit = SIDE - 1;
    top.insert(SIDE, 768, limit).unwrap();
    bottom
        .insert(10, limit - top.height(), limit - top.height())
        .unwrap();
    assert!(top.insert(1, 1, limit - bottom.height()).is_err());
    assert!(bottom.insert(SIDE, 1, limit - top.height()).is_err());
    assert_eq!(top.height() + bottom.height(), WHITE_TEXEL.y);
}
