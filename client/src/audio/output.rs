//! CPAL selects the native platform host or its Web Audio host on wasm32.
use super::{Mixer, Ordering};
use cpal::{
    Device, FromSample, SampleFormat, SizedSample, Stream, StreamConfig,
    traits::{DeviceTrait, HostTrait, StreamTrait},
};
use std::io::{Error, Result};

pub struct Output {
    _stream: Stream,
}

impl Output {
    /// Keep the returned stream alive. Call from a user gesture on the web.
    pub fn open<const N: usize>(mixer: Mixer<'static, N>) -> Result<Self> {
        let device = cpal::default_host()
            .default_output_device()
            .ok_or_else(|| Error::other("no audio output device"))?;
        let supported = device.default_output_config().map_err(Error::other)?;
        let config = supported.config();
        #[cfg(target_arch = "wasm32")]
        let config = StreamConfig {
            buffer_size: cpal::BufferSize::Fixed(1024),
            channels: 2,
            ..config
        };
        macro_rules! build {
            ($t:ty) => {
                stream::<$t, N>(&device, &config, mixer)
            };
        }
        let stream = match supported.sample_format() {
            SampleFormat::F32 => build!(f32),
            SampleFormat::F64 => build!(f64),
            SampleFormat::I8 => build!(i8),
            SampleFormat::I16 => build!(i16),
            SampleFormat::I24 => build!(cpal::I24),
            SampleFormat::I32 => build!(i32),
            SampleFormat::I64 => build!(i64),
            SampleFormat::U8 => build!(u8),
            SampleFormat::U16 => build!(u16),
            SampleFormat::U32 => build!(u32),
            SampleFormat::U64 => build!(u64),
            _ => return Err(Error::other("unsupported audio output format")),
        }?;
        stream.play().map_err(Error::other)?;
        Ok(Self { _stream: stream })
    }
}

fn stream<T: SizedSample + FromSample<f32>, const N: usize>(
    device: &Device,
    config: &StreamConfig,
    mut mixer: Mixer<'static, N>,
) -> Result<Stream> {
    let channels = usize::from(config.channels);
    let rate = config.sample_rate.0;
    if channels == 0 || rate == 0 {
        return Err(Error::other("invalid device configuration"));
    }
    let mut buffer = [[0.; 2]; 1024];
    let status = mixer.shared.clone();
    device
        .build_output_stream(
            config,
            move |output: &mut [T], _| {
                for block in output.chunks_mut(channels * buffer.len()) {
                    let frames = &mut buffer[..block.len() / channels];
                    mixer.render(rate, frames);
                    for (dst, [left, right]) in
                        block.chunks_exact_mut(channels).zip(frames.iter().copied())
                    {
                        if channels == 1 {
                            dst[0] = T::from_sample(((left + right) * 0.5).clamp(-1., 1.));
                        } else {
                            dst[0] = T::from_sample(left.clamp(-1., 1.));
                            dst[1] = T::from_sample(right.clamp(-1., 1.));
                            dst[2..].fill(T::EQUILIBRIUM);
                        }
                    }
                }
            },
            move |_| status.failed.store(true, Ordering::Relaxed),
            None,
        )
        .map_err(Error::other)
}
