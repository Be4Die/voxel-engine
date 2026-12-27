//! Only the offscreen benchmark waits for the GPU. Interactive frames never
//! allocate queries, map buffers or wait for timestamp results.
use super::*;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy)]
pub struct FrameProfile {
    /// CPU encoding and queue submission. Excludes GPU wait and mapping.
    pub submit: Duration,
    /// From first world pass through end of geometry, including the sky.
    /// Excludes UI, presentation and readback. None without timestamp support.
    pub gpu_scene: Option<Duration>,
    /// Zero when shadow mapping is disabled and timestamp queries are available.
    pub shadow: Option<Duration>,
    pub geometry: Option<Duration>,
    /// Geometry and shadow passes, excluding clouds, sky and UI.
    pub instances: usize,
    pub draws: usize,
}
pub(super) struct Timer {
    set: QuerySet,
    resolve: Buffer,
    readback: Buffer,
}
impl Timer {
    fn new(device: &Device) -> Self {
        let set = device.create_query_set(&QuerySetDescriptor {
            label: Some("scene timing"),
            ty: QueryType::Timestamp,
            count: 4,
        });
        let buffer = |usage| {
            device.create_buffer(&BufferDescriptor {
                label: None,
                size: 32,
                usage,
                mapped_at_creation: false,
            })
        };
        Self {
            set,
            resolve: buffer(BufferUsages::QUERY_RESOLVE | BufferUsages::COPY_SRC),
            readback: buffer(BufferUsages::COPY_DST | BufferUsages::MAP_READ),
        }
    }
    pub(super) fn pass(&self, start: u32) -> RenderPassTimestampWrites<'_> {
        RenderPassTimestampWrites {
            query_set: &self.set,
            beginning_of_pass_write_index: Some(start),
            end_of_pass_write_index: Some(start + 1),
        }
    }
    pub(super) fn resolve(&self, encoder: &mut CommandEncoder, first_pass: bool) {
        // Resolving unwritten queries can block indefinitely on Vulkan.
        let start = if first_pass { 0 } else { 2 };
        encoder.resolve_query_set(&self.set, start..4, &self.resolve, 0);
        encoder.copy_buffer_to_buffer(&self.resolve, 0, &self.readback, 0, 32);
    }
    fn read(
        &self,
        device: &Device,
        queue: &Queue,
        shadows: bool,
        sky: bool,
    ) -> Result<[Duration; 3], String> {
        let (tx, rx) = std::sync::mpsc::channel();
        self.readback.slice(..).map_async(MapMode::Read, move |r| {
            let _ = tx.send(r);
        });
        device
            .poll(PollType::wait_indefinitely())
            .map_err(|e| e.to_string())?;
        rx.recv()
            .map_err(|e| e.to_string())?
            .map_err(|e| e.to_string())?;
        let data = self.readback.slice(..).get_mapped_range();
        let ticks = data.as_chunks::<8>().0;
        let delta = |i: usize, j: usize| {
            let dt = u64::from_ne_bytes(ticks[j]).saturating_sub(u64::from_ne_bytes(ticks[i]));
            Duration::from_nanos(
                (dt as f64 * f64::from(queue.get_timestamp_period())).round() as u64,
            )
        };
        // With shadows disabled the first query pair measures the sky,
        // or stays unused if the geometry pass is the only one.
        let end = if shadows || sky { 3 } else { 1 };
        let times = [
            delta(0, end),
            if shadows { delta(0, 1) } else { Duration::ZERO },
            delta(end - 1, end),
        ];
        drop(data);
        self.readback.unmap();
        Ok(times)
    }
}
impl Capture {
    /// Render to a reusable target and wait for completion without copying pixels.
    pub fn profile(
        &mut self,
        camera: &Camera,
        draws: &[Draw<'_>],
        ui: Option<&mut crate::ui::Ui>,
    ) -> Result<FrameProfile, String> {
        let Backend::Wgpu(r) = &mut self.renderer.0;
        let view = self.target.get_or_insert_with(|| {
            r.device
                .create_texture(&TextureDescriptor {
                    label: Some("benchmark target"),
                    size: Extent3d {
                        width: r.width,
                        height: r.height,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: TextureDimension::D2,
                    format: r.format,
                    usage: TextureUsages::RENDER_ATTACHMENT,
                    view_formats: &[],
                })
                .create_view(&Default::default())
        });
        if r.device.features().contains(Features::TIMESTAMP_QUERY) {
            self.timer.get_or_insert_with(|| Timer::new(&r.device));
        }
        let start = Instant::now();
        let calls = r.draw(view, camera, draws, ui, self.timer.as_ref());
        let submit = start.elapsed();
        let times = if let Some(timer) = &self.timer {
            let sky = r
                .sky
                .get_mut()
                .is_some_and(|d| !d.get_mut().unwrap().frame.lighting.submerged);
            Some(timer.read(
                &r.device,
                &r.queue,
                r.shadow.quality != ShadowQuality::Off,
                sky,
            )?)
        } else {
            r.device
                .poll(PollType::wait_indefinitely())
                .map_err(|e| e.to_string())?;
            None
        };
        Ok(FrameProfile {
            submit,
            gpu_scene: times.map(|v| v[0]),
            shadow: times.map(|v| v[1]),
            geometry: times.map(|v| v[2]),
            instances: r.transforms.len(),
            draws: calls,
        })
    }
}
