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
/// Fixed images vary from a 1px ramp to a portrait hundreds of pixels tall.
/// Track the lowest free row per column so short sprites can still fit under
/// a map with a taller neighbour. Glyphs keep their cheaper row allocator.
struct Skyline {
    columns: Box<[u16; SIDE as usize]>,
    height: u32,
}
impl Default for Skyline {
    fn default() -> Self {
        Self {
            columns: Box::new([0; SIDE as usize]),
            height: 0,
        }
    }
}
impl Skyline {
    fn insert(&mut self, w: u32, h: u32, limit: u32) -> io::Result<Image> {
        if w == 0 || h == 0 || w > SIDE || h > SIDE {
            return Err(invalid("invalid UI image size"));
        }
        let width = w as usize;
        // A rectangle can slide left until it reaches the edge or a taller
        // column. Only the drops in the skyline need to be considered.
        let (y, x) = self
            .columns
            .windows(width)
            .enumerate()
            .filter(|(x, span)| *x == 0 || self.columns[x - 1] > span[0])
            .map(|(x, span)| (u32::from(*span.iter().max().unwrap()), x))
            .min()
            .unwrap();
        if y + h > limit {
            return Err(invalid("UI atlas full"));
        }
        self.columns[x..x + width].fill((y + h) as u16);
        self.height = self.height.max(y + h);
        Ok(Image {
            x: x as u32,
            y,
            w,
            h,
        })
    }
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
    images: Skyline,
    fade: Image,
    fade_x: Image,
    glow: Image,
    uploads: Vec<(Image, Vec<u8>)>,
    quads: Vec<Quad>,
    font: FontRef<'static>,
    fallback: Option<FontRef<'static>>,
    heading: Option<FontRef<'static>>,
    // Persistent images pack from the top, disposable glyphs from the bottom.
    text_shelf: Shelf,
    reset_text: bool,
    density: f32,
    glyphs: HashMap<(char, u8, bool), Glyph>,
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
            images: Skyline::default(),
            fade: WHITE_TEXEL,
            fade_x: WHITE_TEXEL,
            glow: WHITE_TEXEL,
            uploads: vec![],
            quads: Vec::with_capacity(1024),
            font,
            fallback: None,
            heading: None,
            text_shelf: Shelf::default(),
            reset_text: false,
            density: 1.,
            glyphs: HashMap::new(),
            scale: [1.; 2],
        };
        // One shared alpha ramp for panel lighting, in the same sprite batch.
        let ramp = (0..64).rev().flat_map(|i| [255, 255, 255, i * 4]).collect();
        ui.fade = ui.image([1, 64], ramp)?;
        ui.fade_x = ui.image(
            [64, 1],
            (0..64).rev().flat_map(|i| [255, 255, 255, i * 4]).collect(),
        )?;
        // A single, smoothly filtered radial falloff works on legacy WebGL too.
        let mut light = Vec::with_capacity(64 * 64 * 4);
        for y in 0..64 {
            for x in 0..64 {
                let [u, v] = [x, y].map(|n| (n as f32 - 31.5) / 31.5);
                let a = (1. - u * u - v * v).max(0.).powi(3);
                light.extend_from_slice(&[255, 255, 255, (255. * a).round() as u8]);
            }
        }
        ui.glow = ui.image([64; 2], light)?;
        ui.update(WHITE_TEXEL, vec![255; 4])?;
        Ok(ui)
    }

    pub fn image(&mut self, [w, h]: [u32; 2], rgba: Vec<u8>) -> io::Result<Image> {
        if w > SIDE || h > SIDE || rgba.len() != (w * h * 4) as usize {
            return Err(invalid("invalid UI pixels"));
        }
        let img = self
            .images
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
    /// One logical unit, widened as needed so a stroke always covers a
    /// physical pixel even when the window is smaller than the canvas.
    pub fn hairline(&self) -> f32 {
        self.density.recip().max(1.)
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
    /// Fade from the left edge. Negative widths reverse the direction.
    pub fn fade_x(&mut self, bounds: Rect, tint: Tint) {
        self.sprite_linear(self.fade_x, bounds, tint)
    }
    /// Soft elliptical highlight or contact shadow, batched with the sprites.
    pub fn glow(&mut self, bounds: Rect, tint: Tint) {
        self.sprite_linear(self.glow, bounds, tint)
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

    /// Optional display face for headings. Keep type selection independent of
    /// size: a 2× label must use the same face as its 1× counterpart.
    pub fn set_heading_font(&mut self, bytes: &'static [u8]) -> io::Result<()> {
        self.heading =
            Some(FontRef::try_from_slice(bytes).map_err(|_| invalid("invalid heading font"))?);
        self.reset_text = true;
        Ok(())
    }

    // A long session can fill the atlas with old sizes or another language.
    // Repack only the glyphs already on screen before placing the new one.
    // This runs on overflow, with no tracking/allocation on the common path.
    fn reclaim_text(&mut self, w: u32, h: u32) -> bool {
        let start = self.images.height;
        let mut visible = HashMap::new();
        for q in &self.quads {
            let [x, y, ..] = q.uv;
            if (start..WHITE_TEXEL.y).contains(&(y as u32)) {
                visible.insert((x as u32, y as u32), [x, y]);
            }
        }
        let mut live: Vec<_> = self
            .glyphs
            .iter()
            .filter_map(|(&key, glyph)| {
                let img = glyph.image?;
                visible.contains_key(&(img.x, img.y)).then_some((key, img))
            })
            .collect();
        live.sort_unstable_by_key(|(_, img)| std::cmp::Reverse((img.h, img.w)));
        // If a single frame is too large, leave all submitted quads intact.
        let limit = SIDE - 1 - start;
        let mut trial = Shelf::default();
        for &(_, img) in &live {
            if trial.insert(img.w, img.h, limit).is_err() {
                return false;
            }
        }
        if trial.insert(w, h, limit).is_err() {
            return false;
        }
        self.glyphs.clear();
        self.text_shelf = Shelf::default();
        self.uploads
            .retain(|(img, _)| img.y < start || img.y == WHITE_TEXEL.y);
        for ((ch, px, heading), old) in live {
            let image = self.glyph(ch, px, heading).image.expect("measured glyph");
            visible.insert((old.x, old.y), [image.x as f32, image.y as f32]);
        }
        for q in &mut self.quads {
            if let Some(pos) = visible.get(&(q.uv[0] as u32, q.uv[1] as u32)) {
                q.uv[..2].copy_from_slice(pos);
            }
        }
        true
    }

    fn glyph(&mut self, ch: char, px: u8, heading: bool) -> Glyph {
        if let Some(g) = self.glyphs.get(&(ch, px, heading)) {
            return *g;
        }
        let face = if heading
            && let Some(face) = &self.heading
            && face.glyph_id(ch).0 != 0
        {
            face
        } else if self.font.glyph_id(ch).0 == 0 {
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
                let limit = SIDE - 1 - self.images.height;
                let mut img = match self.text_shelf.insert(w, h, limit) {
                    Ok(img) => img,
                    Err(_) if !self.reset_text && self.reclaim_text(w, h) => self
                        .text_shelf
                        .insert(w, h, limit)
                        .expect("checked shelf capacity"),
                    Err(_) => {
                        self.reset_text = true;
                        return meta;
                    }
                };
                img.y = SIDE - 1 - img.y - h;
                let mut rgba = vec![255; (w * h * 4) as usize];
                g.draw(|x, y, a| rgba[((x + y * w) * 4 + 3) as usize] = (a * 255.).round() as u8);
                self.uploads.push((img, rgba));
                meta.offset = [bounds.min.x, bounds.min.y];
                meta.image = Some(img);
            }
        }
        self.glyphs.insert((ch, px, heading), meta);
        meta
    }
    fn text_pixels(&self, size: f32) -> u8 {
        (size * self.density).round().clamp(1., 128.) as u8
    }
    pub fn width(&mut self, text: &str, size: f32) -> f32 {
        self.measure(text, size, false)
    }
    pub fn heading_width(&mut self, text: &str, size: f32) -> f32 {
        self.measure(text, size, true)
    }
    fn measure(&mut self, text: &str, size: f32, heading: bool) -> f32 {
        let px = self.text_pixels(size);
        text.chars()
            .map(|ch| self.glyph(ch, px, heading).advance)
            .sum::<f32>()
            * (size / px as f32)
    }
    pub fn text(&mut self, pos: [f32; 2], text: &str, size: f32, tint: Tint) {
        self.label(pos, text, size, tint, f32::INFINITY);
    }
    pub fn label(&mut self, pos: [f32; 2], text: &str, size: f32, tint: Tint, max_width: f32) {
        self.typeset(pos, text, size, tint, max_width, false);
    }
    pub fn heading(&mut self, pos: [f32; 2], text: &str, size: f32, tint: Tint, max_width: f32) {
        self.typeset(pos, text, size, tint, max_width, true);
    }
    fn typeset(
        &mut self,
        [x, y]: [f32; 2],
        text: &str,
        size: f32,
        tint: Tint,
        max_width: f32,
        heading: bool,
    ) {
        let px = self.text_pixels(size);
        let advance = size / px as f32;
        let unit = self.density.recip();
        let mut pen = 0.;
        for ch in text.chars() {
            let g = self.glyph(ch, px, heading);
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
    let (mut top, mut bottom) = (Skyline::default(), Shelf::default());
    let limit = SIDE - 1;
    top.insert(SIDE, 768, limit).unwrap();
    bottom
        .insert(10, limit - top.height, limit - top.height)
        .unwrap();
    assert!(top.insert(1, 1, limit - bottom.height()).is_err());
    assert!(bottom.insert(SIDE, 1, limit - top.height).is_err());
    assert_eq!(top.height + bottom.height(), WHITE_TEXEL.y);
}

#[test]
fn short_images_fit_beside_taller_ones_and_failed_uploads_leave_no_gaps() {
    let mut images = Skyline::default();
    let a = images.insert(512, 512, 768).unwrap();
    let b = images.insert(SIDE - 512, 768, 768).unwrap();
    assert_eq!((a.x, a.y, b.x, b.y), (0, 0, 512, 0));
    assert!(images.insert(513, 256, 768).is_err());
    assert!(images.insert(0, 256, 768).is_err());
    let c = images.insert(512, 256, 768).unwrap();
    assert_eq!((c.x, c.y, images.height), (0, 512, 768));
    assert!(images.insert(1, 1, 768).is_err());
}
